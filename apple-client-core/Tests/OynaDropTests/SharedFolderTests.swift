@testable import OynaDrop
import XCTest

final class SharedFolderTests: XCTestCase {
    func testOnlyRegularVisibleChildrenAreShared() throws {
        let files = FileManager.default
        let root = files.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let directory = root.appendingPathComponent("chosen")
        try files.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? files.removeItem(at: root) }
        let secret = root.appendingPathComponent("outside.txt")
        try Data([1]).write(to: secret)
        try files.createSymbolicLink(at: directory.appendingPathComponent("alias"), withDestinationURL: secret)
        try files.linkItem(at: secret, to: directory.appendingPathComponent("linked"))
        try Data([2]).write(to: directory.appendingPathComponent(".hidden"))
        try files.createDirectory(at: directory.appendingPathComponent("child"), withIntermediateDirectories: false)
        try Data([3]).write(to: directory.appendingPathComponent("child/hidden.txt"))
        try Data([4]).write(to: directory.appendingPathComponent("visible.txt"))
        let snapshot = try SharedFolder.load(directory)
        XCTAssertEqual(snapshot.map { $0.0 }, ["visible.txt"])
        XCTAssertEqual(snapshot.first?.1, Data([4]))
    }
}
