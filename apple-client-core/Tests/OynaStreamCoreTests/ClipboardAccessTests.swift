import Foundation
import Testing
@testable import OynaStreamCore

@Test func clipboardAccessFollowsTheCurrentOffer() throws {
    func decode(_ fields: String) throws -> HostFeatures {
        let json = #"{"version":1,"audio":false,"displays":[],\#(fields)}"#
        return try JSONDecoder().decode(HostFeatures.self, from: Data(json.utf8))
    }

    #expect(!HostFeatures().canUseClipboard)
    #expect(try decode(#""clipboard":true"#).canUseClipboard)
    #expect(try !decode(#""clipboard":false"#).canUseClipboard)
    #expect(try !decode(#""clipboard":true,"viewOnly":true"#).canUseClipboard)
}
