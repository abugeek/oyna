using Windows.Devices.Bluetooth.Advertisement;

namespace Oyna.WinUI;

/// <summary>
/// Hears how near the person's other devices are (task 29, section 3.6).
/// Windows lets an app listen to Bluetooth but not send a device's id, so this
/// PC is found by name on the network only. Without Bluetooth nothing is heard
/// and the person picks a device.
/// </summary>
internal sealed class DropRadio
{
    private BluetoothLEAdvertisementWatcher? _watcher;

    /// <summary>Whether being near can tell the devices apart.</summary>
    internal bool Hears => _watcher?.Status == BluetoothLEAdvertisementWatcherStatus.Started;

    /// <param name="heard">A service UUID in network order and its strength in dBm, on another thread.</param>
    internal void Listen(Action<byte[], short> heard)
    {
        Stop();
        try
        {
            var watcher = new BluetoothLEAdvertisementWatcher
            {
                // A phone puts its id in the answer to a question.
                ScanningMode = BluetoothLEScanningMode.Active,
            };
            watcher.Received += (_, spoken) =>
            {
                foreach (var id in spoken.Advertisement.ServiceUuids)
                {
                    heard(id.ToByteArray(bigEndian: true), spoken.RawSignalStrengthInDBm);
                }
            };
            watcher.Start();
            _watcher = watcher;
        }
        catch (Exception error)
        {
            Log.Write("drop", $"no Bluetooth: {error.Message}");
        }
    }

    internal void Stop()
    {
        try
        {
            _watcher?.Stop();
        }
        catch (Exception error)
        {
            Log.Write("drop", $"Bluetooth did not stop: {error.Message}");
        }
        _watcher = null;
    }
}
