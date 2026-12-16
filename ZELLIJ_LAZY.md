# Zellij Lazy rendering optimizations

This branch adds optional, visibility-aware rendering throttling and lazy work
skipping to reduce background CPU usage for sessions with hidden/unfocused
panes, without changing terminal state, scrollback, forwarded queries, or
running processes.

## Features

- **Lazy pane render reports**: `PaneRenderReport` viewports are only collected
  when there are pane render subscribers (CLI subscribers or plugins subscribed
  to `Event::PaneRenderReport`).
- **PTY byte coalescing**: queued `PtyBytes` instructions are drained in the
  screen thread, coalesced per PTY while preserving byte order, and processed
  as a single batch.
- **Cheaper dirty tracking**: `OutputBuffer` avoids repeated line inserts using
  dirty flags; visual tracking can be paused entirely for hidden tabs.
- **Configurable per-pane FPS limits**:
  - `lazy_focused_fps <u32>` (default `30`, `0` disables the limit)
  - `lazy_unfocused_fps <u32>` (default `10`, `0` disables the limit)
  Panes that skip a frame schedule a delayed render for the remaining
  interval. Hidden tabs/clients do not request frames.
- **Hidden tabs/clients**:
  - PTY output for tabs without visible clients does not schedule renders.
  - Hidden tabs pause visual dirty-tracking while continuing VTE/Grid parsing
    and updating terminal state/scrollback.
  - When a tab or client becomes visible again, a full clean frame is forced.
- **Optional visibility control socket**: a Unix socket at
  `lazy_control/<session>` accepts `set <window_id> <window_id> ...` lines from
  an external visibility helper. The server associates clients with
  `WINDOWID` from `/proc/<pid>/environ` (using `SO_PEERCRED`) and filters hidden
  clients from composition/frame delivery without detaching them. When the
  socket is absent or no visibility set has been received, behavior is
  unchanged.

## Configuration example

```kdl
lazy_focused_fps 30
lazy_unfocused_fps 10
```

All optimizations are internal/backward-compatible; existing layouts and
sessions require no migration.

## Testing

- `cargo check --tests -p zellij-server` and `cargo check --release -p zellij-server`.
- Unit tests cover lazy FPS option parsing/serialization, delayed render
  deadlines, dirty-tracking pause/resume behavior, and hidden visual-update
  fidelity (VTE parsing/state preserved while tracking is paused).
- Controlled end-to-end performance benchmarking is not included in this PR;
  measurements are environment and workload dependent and should be validated
  separately with a reproducible workload.
