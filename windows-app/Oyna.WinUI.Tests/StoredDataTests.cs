using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class StoredDataTests
{
    [Fact]
    public void Erase_removes_everything_listed_and_the_old_keys_but_keeps_the_screen_layout()
    {
        var root = Directory.CreateTempSubdirectory("oyna-stored-").FullName;
        try
        {
            var data = Path.Combine(root, "OynaData");
            var old = Path.Combine(root, "Oyna", "device");
            var logs = Path.Combine(root, "Oyna", "logs");
            foreach (var directory in new[] { Path.Combine(data, "device"), old, logs })
            {
                Directory.CreateDirectory(directory);
            }
            File.WriteAllText(Path.Combine(data, "device", "identity.sealed"), "key");
            File.WriteAllText(Path.Combine(data, "device", "trust.sealed"), "trust");
            File.WriteAllText(Path.Combine(data, "device", "sessions.json"), "{}");
            File.WriteAllText(Path.Combine(data, "devices.json"), "{}");
            File.WriteAllText(Path.Combine(data, "topology.json"), "{}");
            File.WriteAllText(Path.Combine(old, "identity.sealed"), "old key");
            File.WriteAllText(Path.Combine(logs, "winui.log"), "line");

            var items = StoredData.Items(data, logs);
            Assert.Equal(["identity", "devices", "sessions", "settings", "logs"], items.Select(item => item.Key));
            Assert.Equal(3, items[0].Bytes);
            foreach (var item in items)
            {
                Assert.True(Strings.HasKey("en", $"stored.{item.Key}") && Strings.HasKey("en", $"stored.{item.Key}_detail"));
            }

            Assert.Empty(StoredData.Erase(data, old, logs));
            Assert.Empty(StoredData.Items(data, logs));
            Assert.False(Directory.Exists(old));
            Assert.True(File.Exists(Path.Combine(data, "topology.json")));
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }
}
