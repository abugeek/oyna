using Oyna.WinUI;
using Xunit;

namespace Oyna.WinUI.Tests;

public class AddressPolicyTests
{
    [Fact]
    public void AKnownAddressStaysWhileItAnswers()
    {
        Assert.Equal(AddressPolicy.Answer.Take, AddressPolicy.Decide("10.0.0.5", false, "10.0.0.5"));
        Assert.Equal(AddressPolicy.Answer.Keep, AddressPolicy.Decide("10.0.0.5", true, "192.168.128.1"));
        Assert.Equal(AddressPolicy.Answer.Keep, AddressPolicy.Decide("10.0.0.5", true, "fe80::1"));
    }

    [Fact]
    public void AnotherAddressWaitsForTheKnownOne()
    {
        Assert.Equal(AddressPolicy.Answer.Wait, AddressPolicy.Decide("10.0.0.5", false, "10.0.0.6"));
        Assert.Equal(AddressPolicy.Answer.Wait, AddressPolicy.Decide("10.0.0.5", false, "fe80::1"));
    }

    [Fact]
    public void AnIPv4AddressReplacesAnIPv6One()
    {
        Assert.Equal(AddressPolicy.Answer.Take, AddressPolicy.Decide("fe80::1", true, "10.0.0.5"));
        Assert.Equal(AddressPolicy.Answer.Keep, AddressPolicy.Decide("fe80::1", true, "fe80::2"));
    }
}
