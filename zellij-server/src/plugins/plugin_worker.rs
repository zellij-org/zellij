use crate::plugins::error_log::{self, crash_message, Message as ErrorMessage};
use crate::plugins::plugin_map::PluginEnv;
use crate::plugins::zellij_exports::wasi_write_object;
use wasmi::{Instance, Store};
use zellij_utils::diagnostics::PluginErrorKind;
use zellij_utils::errors::DETAILS_IN_LOG;

use prost::Message;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use zellij_utils::errors::prelude::*;
use zellij_utils::plugin_api::message::ProtobufMessage;

pub struct RunningWorker {
    pub instance: Instance,
    pub name: String,
    pub store: Store<PluginEnv>,
}

impl RunningWorker {
    pub fn new(store: Store<PluginEnv>, instance: Instance, name: &str) -> Self {
        RunningWorker {
            store,
            instance,
            name: name.into(),
        }
    }
    /// Hands the worker a message. What goes wrong is in its plugin's error
    /// log too: a trap as a crash, and a message the worker couldn't take
    /// as a failure.
    pub fn send_message(&mut self, message: String, payload: String) -> Result<()> {
        let err_context = || format!("Failed to send message to worker");
        let protobuf_message = ProtobufMessage {
            name: message,
            payload,
            ..Default::default()
        };
        let protobuf_bytes = protobuf_message.encode_to_vec();
        let handed_over = self
            .instance
            .get_typed_func::<(), ()>(&mut self.store, &self.name)
            .map_err(|error| anyhow!(error))
            .and_then(|work_function| {
                wasi_write_object(self.store.data(), &protobuf_bytes)?;
                Ok(work_function)
            })
            .with_context(err_context);
        let work_function = match handed_over {
            Ok(work_function) => work_function,
            Err(error) => {
                self.report(
                    PluginErrorKind::Failed,
                    ErrorMessage::new(
                        &format!("a worker couldn't take a message; {DETAILS_IN_LOG}"),
                        &format!("{error:#}"),
                    ),
                );
                return Err(error);
            },
        };
        if let Err(error) = work_function
            .call(&mut self.store, ())
            .with_context(err_context)
        {
            // Unless the worker's panic, reported already, caused the trap.
            let panic_reported = self
                .store
                .data()
                .panic_reported
                .swap(false, std::sync::atomic::Ordering::Relaxed);
            if !panic_reported {
                self.report(
                    PluginErrorKind::Crashed,
                    crash_message(&format!("{error:?}")),
                );
            }
            return Err(error);
        }
        Ok(())
    }

    /// In its plugin's error log: a worker's errors are its plugin's.
    fn report(&self, kind: PluginErrorKind, message: ErrorMessage) {
        let env = self.store.data();
        error_log::report(&env.senders, env.plugin_id, kind, None, None, message);
    }
}

pub enum MessageToWorker {
    Message(String, String), // message, payload
    Exit,
}

pub fn plugin_worker(mut worker: RunningWorker) -> UnboundedSender<MessageToWorker> {
    let (sender, mut receiver): (
        UnboundedSender<MessageToWorker>,
        UnboundedReceiver<MessageToWorker>,
    ) = unbounded_channel();
    crate::global_async_runtime::get_tokio_runtime().spawn({
        async move {
            loop {
                match receiver.recv().await {
                    Some(MessageToWorker::Message(message, payload)) => {
                        if let Err(e) = worker.send_message(message, payload) {
                            log::error!("Failed to send message to worker: {:?}", e);
                        }
                    },
                    Some(MessageToWorker::Exit) => {
                        break;
                    },
                    None => {
                        log::error!("Failed to receive worker message on channel");
                        break;
                    },
                }
            }
        }
    });
    sender
}
