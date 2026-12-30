# Browser concurrency models

The [TLA+ workflow](../../.github/workflows/tla.yml) checks every model on
pull requests and pushes to main that change a model, configuration or the
workflow itself. Add each model directly in this directory with matching
`.tla` and `.cfg` filenames. README-only edits skip the checks.

Install [Everystate 0.4.14](https://github.com/mattzcarey/everystate/releases/tag/v0.4.14)
from the release or with `cargo install --locked everystate --version 0.4.14`.
Run from the repository root. The temporary directory keeps experiments
out of the checkout.

```sh
work=$(mktemp -d)
cp docs/tla/*.tla docs/tla/*.cfg "$work/"
cd "$work"
everystate NavigationCancellation.tla
everystate MediaDelivery.tla
```

## Navigation cancellation

[NavigationCancellation.tla](NavigationCancellation.tla) follows one turn of
[the desktop worker](../../crates/desktop/src/worker.rs). The worker has
entered its loop and a navigation command is waiting. Closing the tab sets
the shutdown flag and queues Close. The model records the document ID at
shutdown. No later navigation decision should increment it.

Everystate checked 11 distinct states. In the temporary cfg file, turn off
one check at a time and rerun Everystate to reproduce the two failure paths.

- With `CheckFollow = FALSE`, the worker starts a load, the tab closes,
  and the response queues a meta refresh. Following it starts document 2.
  The Rust test `close_during_load_cancels_pending_refresh` reproduces
  this order by withholding a local HTTP response until the worker's
  window-side owner has been dropped.
- With `CheckDispatch = FALSE`, the tab closes while the worker is waiting
  to receive a command. A navigation ahead of Close in the queue starts
  document 1 after shutdown.

The model treats the shutdown check as the decision to start a navigation.
It assumes the worker sees the flag and combines the decision and document
increment into one step. It does not model memory ordering, abort ongoing
network I/O, or cover a second navigation replacing the first in an open tab.

## Video source replacement

[MediaDelivery.tla](MediaDelivery.tla) models the request and picture slots in
[delivery.rs](../../crates/engine/src/media/delivery.rs). Can an old decode
overwrite the replacement? Can the final request get stranded when several
source changes share one wake?

Everystate explored 55 distinct states. Both properties passed.

- **NoStaleFrame** checks that any picture shown belongs to the selected
  source. No scheduling assumption is needed for this safety check.
- **EventuallyShown** checks that once replacements stop, the final source
  eventually stays on screen. Weak fairness means continuously enabled
  operations eventually run, including finishing a decode and polling.

### Try breaking it

In the temporary copy, try each change independently.

1. Set `CheckPending = FALSE` in the cfg file and rerun Everystate. This removes
   the effect of `if slot.request.is_some() { continue; }` in `run`.
   The worker takes A, the page requests B, the worker publishes A and
   the page polls A. Clearing the ready slot in `sync` alone is insufficient.
2. Restore `TRUE`. In `Send`, replace `wake' = TRUE` with
   `wake' = (worker = "idle")` and rerun Everystate. A busy worker can
   miss the wake for B. It discards A and sleeps with B pending. Everystate reports
   a temporal violation ending in stuttering, meaning the state can stay
   unchanged forever.

### Scope

One page repeatedly switches one node between two distinct media sources.
A second selection of A counts as the same media. Each request that the
worker takes produces one successful decode. The model omits playback ticks
(which could wake a sleeping worker), pause, removal, failures, navigation,
audio and compositor feeds. It checks the modeled protocol. Rust tests
still need to check lock boundaries, source identity and actual rendering.
