# Xorg Integration Tests baseline

The first baseline was recorded on 2026-12-10 with the XIT revision in
[`tools/xit/XIT_COMMIT`](../tools/xit/XIT_COMMIT) (`117d9ae`). The oracle was
Xorg 21.1.26 with the dummy video and inputtest drivers. yserver ran headless
with `--features xit` on lavapipe.

| Selection | Cases | Pass on both | Diverge | Unsupported on yserver | Oracle failure | Did not run |
|---|---:|---:|---:|---:|---:|---:|
| [CI filter](../tools/xit/ci-filter) | 27 | 26 | 1 | 0 | 0 | 0 |
| Exploratory (`*Grab*:-*Touch*:*Gesture*`) | 60 | 26 | 1 | 33 | 0 | 0 |

Xorg passed every case in both selections. The exploratory run adds 32
`BarrierNotify` cases that request `AccelerationProfile` and one
`PointerKeyboardGrabTest.PointerAsyncKeyboardSyncKeyboardReplay` case that
creates a touch device. Both capabilities are outside the current adapter's scope.

## Known divergences

| Test | yserver result |
|---|---|
| `GrabModeTest.PointerSyncKeyboardAsync/1` | Receives XI2 FocusIn where the test expects ButtonPress. |

The same case diverges in both runs. Fixed since the first baseline:
`PointerGrabTypeTest.DifferentGrabTypesProhibited/2` and `/6` (a grab of another
type answers `AlreadyGrabbed`) and `PointerSingleGrabTypeTest.OverwriteGrab/1` (an
XI1 grab delivers only the event classes it asked for). CI checks the results against
[`tools/xit/known-divergences`](../tools/xit/known-divergences). Remove a case
from that list and update this baseline when its fix lands.

## Reproduce the CI selection

```sh
sh tools/xit/build.sh
filter=$(cat tools/xit/ci-filter)
just xit-xorg "$filter"
just xit-yserver "$filter" || [ "$?" -eq 1 ]
just xit-compare
```

The runner exits with status 1 when gtest completes with test failures.
It keeps XML and failure logs under `target/xit/results/`.
