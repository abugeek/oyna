using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class LaunchArgumentsTests
{
    [Fact]
    public void EmptyArgsKeepDefaultSingleInstanceConfig()
    {
        var parsed = LaunchArguments.Parse([]);

        Assert.Null(parsed.InstanceId);
        Assert.Null(parsed.Port);
        Assert.Null(parsed.DataDir);
        Assert.False(parsed.AllowMultiInstance);
        Assert.False(parsed.AllowLocalhostDiscovery);
    }

    [Fact]
    public void ParsesSpaceSeparatedMultiInstanceAndLocalhostFlags()
    {
        var parsed = LaunchArguments.Parse(
            ["--instance", "viewer", "--port", "5912", "--data-dir", @"C:\Temp\OynaViewer", "--allow-localhost"]);

        Assert.Equal("viewer", parsed.InstanceId);
        Assert.Equal((ushort)5912, parsed.Port);
        Assert.Equal(@"C:\Temp\OynaViewer", parsed.DataDir);
        Assert.True(parsed.AllowMultiInstance);
        Assert.True(parsed.AllowLocalhostDiscovery);
    }

    [Fact]
    public void ParsesEqualsFormAndIgnoresInvalidPort()
    {
        var parsed = LaunchArguments.Parse(
            ["--instance=host", "--port=99999", "--multi-instance"]);

        Assert.Equal("host", parsed.InstanceId);
        Assert.Null(parsed.Port);
        Assert.True(parsed.AllowMultiInstance);
        Assert.False(parsed.AllowLocalhostDiscovery);
    }

    [Fact]
    public void MissingFlagValueDoesNotConsumeNextFlag()
    {
        var parsed = LaunchArguments.Parse(["--instance", "--allow-localhost", "--port=5911"]);

        Assert.Null(parsed.InstanceId);
        Assert.Equal((ushort)5911, parsed.Port);
        Assert.False(parsed.AllowMultiInstance);
        Assert.True(parsed.AllowLocalhostDiscovery);
    }
}
