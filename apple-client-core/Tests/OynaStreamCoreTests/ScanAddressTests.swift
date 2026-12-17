import Testing
@testable import OynaStreamCore

struct ScanAddressTests {
    @Test func scanLinksAreRecognised() {
        #expect(ScanAddress.isScanLink("oyna://p#AAAA"))
        #expect(ScanAddress.isScanLink("https://oyna.example/p#AAAA"))
        #expect(!ScanAddress.isScanLink("oyna://open?device=1"))
    }

    @Test func ipv4KeepsItsPort() {
        #expect(ScanAddress.split("10.0.0.2:5902", defaultPort: 5901)! == ("10.0.0.2", 5902))
        #expect(ScanAddress.split("10.0.0.2", defaultPort: 5901)! == ("10.0.0.2", 5901))
    }

    @Test func ipv6IsNotCutAtItsColons() {
        #expect(ScanAddress.split("[fe80::1]:5902", defaultPort: 5901)! == ("fe80::1", 5902))
        #expect(ScanAddress.split("[fe80::1]", defaultPort: 5901)! == ("fe80::1", 5901))
        #expect(ScanAddress.split("fe80::1", defaultPort: 5901)! == ("fe80::1", 5901))
    }

    @Test func brokenAddressesAreRefused() {
        #expect(ScanAddress.split("", defaultPort: 5901) == nil)
        #expect(ScanAddress.split(":5901", defaultPort: 5901) == nil)
        #expect(ScanAddress.split("host:port", defaultPort: 5901) == nil)
        #expect(ScanAddress.split("host:70000", defaultPort: 5901) == nil)
        #expect(ScanAddress.split("[fe80::1", defaultPort: 5901) == nil)
    }
}
