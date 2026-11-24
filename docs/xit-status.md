# Xorg Integration Tests baseline

The first baseline was recorded on 2026-12-10 with XIT revision `117d9ae`; the
CI filter row below is the 2026-12-14 run at `4f556d1`, the revision now in
[`tools/xit/XIT_COMMIT`](../tools/xit/XIT_COMMIT). The oracle was
Xorg 21.1.26 with the dummy video and inputtest drivers. yserver ran headless
with `--features xit` on lavapipe.

| Selection | Cases | Pass on both | Diverge | Unsupported on yserver | Oracle failure | Did not run |
|---|---:|---:|---:|---:|---:|---:|
| [CI filter](../tools/xit/ci-filter) | 56 | 56 | 0 | 0 | 0 | 0 |
| Exploratory (`*Grab*:-*Touch*:*Gesture*`) | 60 | 27 | 0 | 33 | 0 | 0 |

Xorg passed every case in both selections. The exploratory run adds 32
`BarrierNotify` cases that request `AccelerationProfile` and one
`PointerKeyboardGrabTest.PointerAsyncKeyboardSyncKeyboardReplay` case that
creates a touch device. Both capabilities are outside the current adapter's scope.

The `Coordinate Transformation Matrix` property removed the 25 `BadAtom`
failures of the transformation-matrix tests. The 24
`PointerRelativeRotationMatrixTest.RotationTest` cases now pass on both, but
they only set the matrix: their motion loop stops at the first coordinate,
`{1, 0}`. `PointerRelativeTransformationMatrixTest.IgnoreTranslationComponent`
still gets `BadAtom`: it sets `Device Accel Profile`, which yserver lacks.

## Known divergences

None: yserver matches Xorg on every case of both selections. Fixed since the
first baseline:

| Test | Fix |
|---|---|
| `PointerGrabTypeTest.DifferentGrabTypesProhibited/2` and `/6` | A grab of another type answers `AlreadyGrabbed`. |
| `PointerSingleGrabTypeTest.OverwriteGrab/1` | An XI1 grab delivers only the event classes it asked for. |
| `GrabModeTest.PointerSyncKeyboardAsync/1` | Keyboard grab focus events go to window selectors, not to the grab owner. |
| `XI1Test.ChangeDeviceKeyMappingOnKeylessDeviceIsBadMatch` (added to the fork with its fix) | ChangeDeviceKeyMapping on a device without keys is `BadMatch`. |
| `XIQueryVersionTest.OverrideXI2Version` | A repeated XIQueryVersion below 2.2 answers the first version; a lower one is `BadValue`. |
| `XTest.DisabledDevicesCtl` | ChangeDeviceControl on an XTest device is `BadMatch`. |
| `XTestPhysicalDeviceTest.ReleaseXTestOnPhysicalRelease` | A physical button release also releases the button XTEST holds. |
| `MiscServerTest.DoubleSegfault` | A SIGSEGV logs "Caught signal" once and aborts. |

CI checks the results against
[`tools/xit/known-divergences`](../tools/xit/known-divergences). A new divergence
fails CI; list it there only while its fix is pending.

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
