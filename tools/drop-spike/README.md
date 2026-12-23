# Drop test: can phones receive files?

Throwaway code for step 1 of the [Drop plan](../../docs/tasks/29-drop/IMPLEMENTATION_PLAN.md).
Delete it once step 2 lands. It runs Oyna's real identity, mutual TLS 1.3, file
receiver and file saver inside two bare phone apps. Only one sender, whose key
is compiled in, may send. The keys here are stored unsealed: never reuse this
code in the product. Port 5978 accepts and discards plain test bytes.

    ./run.sh android
    ./run.sh iphone DEVICE_ID          # xcrun devicectl list devices
    ./run.sh log android | log iphone DEVICE_ID
    cd rust && ./target/release/send PHONE_IP 100     # megabytes; add MB/s to slow it down
    cd rust && ./target/release/send PHONE_IP name    # same name twice
    cd rust && ./target/release/send PHONE_IP plain 40
    ./hour-test.sh PHONE_IP

`run.sh iphone` may fail to start the app while the iPhone is locked.

## Results, 2026-12-23

Mac (802.11ac, 5 GHz, -68 dBm) to an iPhone 15 Pro Max and an Honor TFY-LX1.

| Question | Result |
|---|---|
| 100 MB arrives on the iPhone, byte for byte | Yes, same SHA-256 |
| 100 MB arrives on the Honor, byte for byte | Yes over Wi-Fi, 3 of 3, same SHA-256 |
| The final file name works on Android | Not at first: SELinux denies hard links (`denied { link }`). Fixed in `crates/protocol/src/files/fs_unix.rs` with an exclusive rename when linking fails. A second file still becomes "name (2)" |
| An iPhone transfer finishes after leaving the app | Yes with `BGContinuedProcessingTask`: 200 MB, left at 10 s, finished at 50 s. Without it the app froze at once and the transfer failed. One run each |
| The Honor receives after an hour, screen off, unplugged | **Yes, but only after the person sets the app to manual in Honor's "App launch" settings.** 1 MB after an hour of silence, then 100 MB with the same SHA-256. Without that, Honor froze the app about 5 seconds after the cable came out |

Speed, 40 MB, three runs each, Drop and a plain copy taking turns:

| Phone | Drop | Plain copy |
|---|---|---|
| iPhone | 10.6, 11.2, 11.7 MB/s | 10.0, 11.3, 11.7 MB/s |
| Honor | 6.1, 1.1, 6.0 MB/s | 2.5, 4.0, 3.5 MB/s |

Drop is not the limit on the iPhone. The Honor's Wi-Fi varied too much to give
a ratio, and one Drop run was much slower than the rest.

## Honor on battery

Honor's battery manager (`com.hihonor.powergenie`) freezes background apps within
seconds of charging stopping, even with a `connectedDevice` foreground service.
Ping still answers and TCP may still open, but the app does not reply. It freezes
nothing while the phone charges or while the app is on screen, and
`dumpsys battery unplug` does not fool it.

Second run, five variants at once. Each app logged `screen=off charging=false`
from 11:29:19 until 13:06. Every variant had its notification permission.

| Variant | Notification | Extra | App launch setting | 1, 5, 20 min | After 1 more hour | 100 MB |
|---|---|---|---|---|---|---|
| low | quiet | none | automatic | no | no | |
| wake | normal | wake lock | automatic | no | no | |
| exempt | normal | Android's battery exemption | automatic | no | no | |
| normal | normal | none | **manual** | yes | yes | same SHA-256 |
| manual | normal | none | **manual** | yes | yes | same SHA-256 |

- The log says both survivors were spared "by user", and Honor's settings page
  shows exactly those two on manual. `normal` was meant to stay on automatic, so
  it is a second pass for the setting, not a pass for the notification.
- `wake` and `exempt` had the same notification and were frozen, so neither the
  notification, a wake lock nor Android's exemption is enough.
- Not known: whether a quiet notification works together with the setting, which
  of the setting's three options matters, and what other brands do.
- The settings page opens from `adb` with
  `com.hihonor.systemmanager/.startupmgr.ui.StartupNormalAppListActivity`.
  Whether a normal app may open it is not tested.

An earlier run was thrown away: the phone was charging during its first rounds,
and its one survivor was simply open on a screen that never turned off.

## Not tested

Locking the iPhone during a transfer, a person cancelling the system's progress
display, swiping the Android app away, a reboot, and battery use.
