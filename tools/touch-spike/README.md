# Touch test (throwaway)

Can Oyna notice that two devices touched, reliably enough for a "touch to
Drop" gesture? This is a standalone app, not part of any Oyna build. Delete it
once the question is answered.

Each device broadcasts a Bluetooth LE service UUID holding a random id and a
bump counter. A touch is: the signal is strong **and** every device with a
motion sensor felt a bump within 800 ms. Nothing connects and no file is sent.
Closeness is only a hint; it never replaces pairing.

## Run

```bash
./run.sh mac
./run.sh android
./run.sh iphone DEVICE_ID   # xcrun devicectl list devices
```

Run them one after another. Allow Bluetooth (Nearby devices on Android) and
keep the app open on every device.

1. **Test 10 touches**: touch the devices when the screen turns orange.
2. **Test false alarms**: for 60 s shake and tap the devices and put them down
   side by side on one table, without touching them together.
3. `./run.sh logs [IPHONE_ID]` prints the results and the signal and bump
   strengths. The limits are fixed in the code so runs can be compared:
   `rssiMin` / `RSSI_MIN` (closeness) and `jerkMin` / `JERK_MIN` (bump).

Test one pair at a time and close the app on any third device. Start each test
on one device only.

Suggested pass mark: at least 9 of 10 touches and no false alarm in a minute,
for each pair of devices.

`./check.sh` checks the touch rules (Swift and Java copies) and the log summary.

Not covered: Windows (it can't broadcast a service UUID this way, so it needs
its own format), iPhone with the app closed, and streaming at the same time.

## Findings, 2026-12-23 (iPhone 15 Pro Max, Honor TFY-LX1, MacBook)

- All three hear each other over Bluetooth LE. On Android with Location off,
  the scan returned nothing until it was filtered by service UUID.
- Requiring a bump on **both** phones is not reliable. Final phone-to-phone
  run: 0 of 10 prompted touches. The Honor was mostly lying flat and felt
  nothing, even when the iPhone felt 0.66 g beside it.
- When both phones did feel a bump together, at least one matched: 3 of 3 live,
  10 of 10 replayed from an earlier run's log at -50 dBm.
- Signal strength alone does not separate touching from a few centimetres
  apart (iPhone and Mac, 10 rounds: the ranges overlap).
- No false alarm in the false-alarm runs, but they prove little: the phones
  hardly moved, and one run had its closeness limit set to -20.

Suggested direction: don't start a transfer from a touch. While someone is
sharing a file, use signal strength to pick the closest device and let them
confirm.
