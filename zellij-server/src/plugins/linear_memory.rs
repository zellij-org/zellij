//! How much linear memory each plugin store holds, readable without locking
//! the plugin.
//!
//! A plugin's `RunningPlugin` mutex is held for each whole `update` and
//! `render` call, and a worker's store lives inside its task, so reading their
//! memory directly would wait on a busy plugin. Instead, the store's resource
//! limiter, which wasmi asks before it allocates or grows a memory, keeps a
//! gauge that diagnostics read without a lock.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use wasmi::{ResourceLimiter, StoreLimits};
use wasmi_core::LimiterError;

use super::PluginId;

/// A store's resource limits, plus a gauge of the linear memory it holds.
pub struct TrackedStoreLimits {
    limits: StoreLimits,
    memory: Arc<StoreMemory>,
    /// The growth approved last, in pages. wasmi can still fail a growth
    /// after the limiter allows it, and then calls `memory_grow_failed`.
    approved_growth: u64,
    /// The largest memory before that growth, in pages.
    largest_before: u64,
}

/// A wasm page: memories grow by whole ones.
const WASM_PAGE_BYTES: u64 = 64 * 1024;

fn pages_of(bytes: usize) -> u64 {
    (bytes as u64).div_ceil(WASM_PAGE_BYTES)
}

/// What a store's memories hold, in pages, as one value: all of them
/// together in its high half, and the largest one, which the limit applies
/// to first, in its low half. One load reads both as they were together:
/// never a total from before a growth with a largest from after it.
#[derive(Debug, Default)]
struct StoreMemory(AtomicU64);

impl StoreMemory {
    /// `(total, largest)`, in pages.
    fn pages(&self) -> (u64, u64) {
        let packed = self.0.load(Ordering::Relaxed);
        (packed >> 32, packed & u64::from(u32::MAX))
    }

    /// Only the store's limiter writes, from whichever thread runs the
    /// store, and never two at once: nothing comes between its read and
    /// its write.
    fn set_pages(&self, total: u64, largest: u64) {
        let half = |pages: u64| pages.min(u64::from(u32::MAX));
        self.0
            .store((half(total) << 32) | half(largest), Ordering::Relaxed);
    }
}

impl TrackedStoreLimits {
    pub fn new(limits: StoreLimits) -> Self {
        TrackedStoreLimits {
            limits,
            memory: Arc::new(StoreMemory::default()),
            approved_growth: 0,
            largest_before: 0,
        }
    }

    /// A handle on the gauges that stops reading once the store is dropped.
    pub fn gauge(&self) -> LinearMemoryGauge {
        LinearMemoryGauge(Arc::downgrade(&self.memory))
    }
}

impl ResourceLimiter for TrackedStoreLimits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool, LimiterError> {
        let allowed = self.limits.memory_growing(current, desired, maximum)?;
        if allowed {
            let (total, largest) = self.memory.pages();
            self.approved_growth = pages_of(desired).saturating_sub(pages_of(current));
            self.largest_before = largest;
            self.memory
                .set_pages(total + self.approved_growth, largest.max(pages_of(desired)));
        }
        Ok(allowed)
    }

    fn memory_grow_failed(&mut self, error: &LimiterError) {
        let (total, _) = self.memory.pages();
        self.memory.set_pages(
            total.saturating_sub(self.approved_growth),
            self.largest_before,
        );
        self.approved_growth = 0;
        self.limits.memory_grow_failed(error);
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool, LimiterError> {
        self.limits.table_growing(current, desired, maximum)
    }

    fn table_grow_failed(&mut self, error: &LimiterError) {
        self.limits.table_grow_failed(error);
    }

    fn instances(&self) -> usize {
        self.limits.instances()
    }

    fn tables(&self) -> usize {
        self.limits.tables()
    }

    fn memories(&self) -> usize {
        self.limits.memories()
    }
}

/// Reads one store's linear memory.
#[derive(Debug, Clone)]
pub struct LinearMemoryGauge(Weak<StoreMemory>);

impl LinearMemoryGauge {
    /// All its memories together, in bytes; `None` once the store is gone.
    pub fn bytes(&self) -> Option<u64> {
        self.sample().map(|(total, _largest)| total)
    }

    /// All its memories together, and its largest memory, in bytes, as
    /// they were at one moment; `None` once the store is gone.
    pub fn sample(&self) -> Option<(u64, u64)> {
        self.0.upgrade().map(|memory| {
            let (total, largest) = memory.pages();
            (total * WASM_PAGE_BYTES, largest * WASM_PAGE_BYTES)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreRole {
    /// The plugin itself, for one client or shared by all.
    Instance,
    Worker,
}

/// Linear memory of one plugin, across its stores.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginLinearMemory {
    pub instances: u32,
    pub workers: u32,
    pub total_bytes: u64,
    /// The largest single memory of any of its stores: the one nearest the
    /// limit, which applies to each memory.
    pub largest_bytes: u64,
}

/// The gauges of every live plugin store, by plugin. A store's entry goes
/// away by itself once the store is dropped, so unloading a plugin needs no
/// bookkeeping here.
#[derive(Debug, Default)]
pub struct LinearMemoryGauges {
    gauges: Vec<(PluginId, StoreRole, LinearMemoryGauge)>,
}

impl LinearMemoryGauges {
    pub fn register(&mut self, plugin_id: PluginId, role: StoreRole, gauge: LinearMemoryGauge) {
        self.prune();
        self.gauges.push((plugin_id, role, gauge));
    }

    fn prune(&mut self) {
        self.gauges.retain(|(_, _, gauge)| gauge.bytes().is_some());
    }

    pub fn by_plugin(&mut self) -> BTreeMap<PluginId, PluginLinearMemory> {
        self.prune();
        let mut by_plugin: BTreeMap<PluginId, PluginLinearMemory> = BTreeMap::new();
        for (plugin_id, role, gauge) in &self.gauges {
            let Some((bytes, largest)) = gauge.sample() else {
                continue;
            };
            let plugin = by_plugin.entry(*plugin_id).or_default();
            match role {
                StoreRole::Instance => plugin.instances += 1,
                StoreRole::Worker => plugin.workers += 1,
            }
            plugin.total_bytes += bytes;
            plugin.largest_bytes = plugin.largest_bytes.max(largest);
        }
        by_plugin
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmi::StoreLimitsBuilder;

    const PAGE: usize = 64 * 1024;

    fn limited_to(bytes: usize) -> TrackedStoreLimits {
        TrackedStoreLimits::new(StoreLimitsBuilder::new().memory_size(bytes).build())
    }

    #[test]
    fn the_gauge_follows_allowed_growth() {
        let mut limits = limited_to(16 * PAGE);
        let gauge = limits.gauge();
        assert!(limits.memory_growing(0, 2 * PAGE, None).unwrap());
        assert!(limits.memory_growing(2 * PAGE, 5 * PAGE, None).unwrap());
        assert_eq!(gauge.bytes(), Some(5 * PAGE as u64));
    }

    #[test]
    fn denied_growth_is_not_counted() {
        let mut limits = limited_to(4 * PAGE);
        let gauge = limits.gauge();
        assert!(limits.memory_growing(0, 2 * PAGE, None).unwrap());
        assert!(!limits.memory_growing(2 * PAGE, 8 * PAGE, None).unwrap());
        assert_eq!(gauge.bytes(), Some(2 * PAGE as u64));
    }

    #[test]
    fn growth_that_fails_after_approval_is_taken_back() {
        let mut limits = limited_to(16 * PAGE);
        let gauge = limits.gauge();
        assert!(limits.memory_growing(0, 2 * PAGE, None).unwrap());
        assert!(limits.memory_growing(2 * PAGE, 6 * PAGE, None).unwrap());
        limits.memory_grow_failed(&LimiterError::OutOfSystemMemory);
        assert_eq!(gauge.bytes(), Some(2 * PAGE as u64));
    }

    #[test]
    fn the_largest_memory_is_one_memory_not_a_store_s_total() {
        // Two memories of 8 pages: the store holds 16, but neither memory is
        // near a 16-page limit.
        let mut limits = limited_to(16 * PAGE);
        let gauge = limits.gauge();
        assert!(limits.memory_growing(0, 8 * PAGE, None).unwrap());
        assert!(limits.memory_growing(0, 8 * PAGE, None).unwrap());
        assert_eq!(gauge.sample(), Some((16 * PAGE as u64, 8 * PAGE as u64)));
        assert!(limits.memory_growing(8 * PAGE, 10 * PAGE, None).unwrap());
        limits.memory_grow_failed(&LimiterError::OutOfSystemMemory);
        assert_eq!(
            gauge.sample(),
            Some((16 * PAGE as u64, 8 * PAGE as u64)),
            "a growth that failed is taken back"
        );
    }

    #[test]
    fn a_sample_is_a_total_and_a_largest_that_were_true_together() {
        // Two memories of 64 pages; the second grows to 192 and the growth
        // fails, over and over, while another thread reads. Every reading
        // is the store before or after a growth: never a mix, such as a
        // total from before with a largest from after.
        let mut limits = limited_to(256 * PAGE);
        let gauge = limits.gauge();
        assert!(limits.memory_growing(0, 64 * PAGE, None).unwrap());
        assert!(limits.memory_growing(0, 64 * PAGE, None).unwrap());
        let before = (128 * PAGE as u64, 64 * PAGE as u64);
        let after = (256 * PAGE as u64, 192 * PAGE as u64);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reading = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = std::thread::spawn({
            let done = done.clone();
            let reading = reading.clone();
            move || {
                let mut readings = 0u64;
                while !done.load(Ordering::Relaxed) {
                    let sample = gauge.sample().unwrap();
                    assert!(sample == before || sample == after, "{sample:?}");
                    readings += 1;
                    reading.store(true, Ordering::Relaxed);
                }
                readings
            }
        });
        // Don't start growing until the reader is reading, or a busy
        // machine can run the whole loop before the reader is scheduled.
        while !reading.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
        for _ in 0..200_000 {
            assert!(limits.memory_growing(64 * PAGE, 192 * PAGE, None).unwrap());
            limits.memory_grow_failed(&LimiterError::OutOfSystemMemory);
        }
        done.store(true, Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
    }

    #[test]
    fn a_count_too_large_for_its_half_saturates() {
        let memory = StoreMemory::default();
        memory.set_pages(u64::MAX, 5);
        assert_eq!(memory.pages(), (u64::from(u32::MAX), 5));
    }

    #[test]
    fn a_real_store_reports_its_memory() {
        use wasmi::{Engine, Linker, Module, Store};
        // (module (memory 3) (func (export "grow") (drop (memory.grow (i32.const 2)))))
        let wasm: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
            0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // type: () -> ()
            0x03, 0x02, 0x01, 0x00, // func 0 has type 0
            0x05, 0x03, 0x01, 0x00, 0x03, // memory: min 3 pages
            0x07, 0x08, 0x01, 0x04, b'g', b'r', b'o', b'w', 0x00, 0x00, // export "grow"
            0x0a, 0x09, 0x01, 0x07, 0x00, 0x41, 0x02, 0x40, 0x00, 0x1a, 0x0b, // code
        ];
        let engine = Engine::default();
        let module = Module::new(&engine, wasm).expect("valid module");
        let mut store = Store::new(&engine, limited_to(16 * PAGE));
        store.limiter(|limits| limits);
        let gauge = store.data().gauge();
        let instance = Linker::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .expect("instantiates");
        assert_eq!(gauge.bytes(), Some(3 * PAGE as u64));
        instance
            .get_typed_func::<(), ()>(&store, "grow")
            .unwrap()
            .call(&mut store, ())
            .unwrap();
        assert_eq!(gauge.bytes(), Some(5 * PAGE as u64));
        drop(store);
        assert_eq!(gauge.bytes(), None, "the store is gone");
    }

    #[test]
    fn gauges_are_summed_by_plugin_and_forgotten_with_their_store() {
        let mut gauges = LinearMemoryGauges::default();
        let mut instance = limited_to(16 * PAGE);
        let mut worker = limited_to(16 * PAGE);
        let mut other_client = limited_to(16 * PAGE);
        instance.memory_growing(0, 4 * PAGE, None).unwrap();
        worker.memory_growing(0, 2 * PAGE, None).unwrap();
        other_client.memory_growing(0, 3 * PAGE, None).unwrap();
        gauges.register(1, StoreRole::Instance, instance.gauge());
        gauges.register(1, StoreRole::Worker, worker.gauge());
        gauges.register(1, StoreRole::Instance, other_client.gauge());
        assert_eq!(
            gauges.by_plugin().get(&1),
            Some(&PluginLinearMemory {
                instances: 2,
                workers: 1,
                total_bytes: 9 * PAGE as u64,
                largest_bytes: 4 * PAGE as u64,
            })
        );
        drop(instance);
        drop(worker);
        drop(other_client);
        assert!(gauges.by_plugin().is_empty());
        assert!(gauges.gauges.is_empty(), "dead gauges are pruned");
    }
}
