import Foundation
import Testing
@testable import OynaStreamCore

@Test func wakeDetailsAreReadFromCapabilities() {
    let payload = Data("""
    {"version":1,"audio":false,"clipboard":true,"displays":[],
     "wake":{"version":1,"interfaces":[
       {"mac":"3c:22:fb:12:34:56","broadcast":"192.168.1.255"},
       {"mac":"","broadcast":"10.0.0.255"},
       {"mac":"aa:bb:cc:dd:ee:ff"}
     ]}}
    """.utf8)
    let interfaces = HostWake.interfaces(fromCapabilities: payload)
    #expect(interfaces == [WakeInterface(mac: "3c:22:fb:12:34:56", broadcast: "192.168.1.255")])
}

@Test func unknownOrMalformedWakeDetailsAreIgnored() {
    #expect(HostWake.interfaces(fromCapabilities: Data(#"{"version":1}"#.utf8)).isEmpty)
    #expect(HostWake.interfaces(fromCapabilities: Data(#"{"wake":{"version":2,"interfaces":[]}}"#.utf8)).isEmpty)
    #expect(HostWake.interfaces(fromCapabilities: Data(#"{"wake":"nope"}"#.utf8)).isEmpty)
    #expect(HostWake.interfaces(fromCapabilities: Data("not json".utf8)).isEmpty)
}
