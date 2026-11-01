import Foundation
import CoreGraphics
import ObjectiveC
import Darwin

/// A logical display size in points, parsed from `WxH`.
public struct VirtualDisplaySize: Equatable, CustomStringConvertible {
    public let width: Int
    public let height: Int

    public init(width: Int, height: Int) {
        self.width = width
        self.height = height
    }

    /// `2560x1440`, `1920X1080`; rejects anything that is not two positive
    /// numbers inside the SPI's descriptor limit.
    public static func parse(_ text: String) -> VirtualDisplaySize? {
        let parts = text.lowercased().split(separator: "x", omittingEmptySubsequences: false)
        guard parts.count == 2,
              let width = Int(parts[0]),
              let height = Int(parts[1]),
              width >= 320, height >= 240,
              width <= 7680, height <= 4320
        else { return nil }
        return VirtualDisplaySize(width: width, height: height)
    }

    public var description: String { "\(width)x\(height)" }
}

/// The private CoreGraphics virtual-display SPI (`CGVirtualDisplay`,
/// macOS 11+), hand-declared because it has no public header.
///
/// The Objective-C interfaces this file speaks, as read from the runtime on
/// macOS 27.2 (26B123):
///
///     @interface CGVirtualDisplayDescriptor : NSObject
///     @property (copy)   NSString *name;
///     @property (assign) unsigned int maxPixelsWide, maxPixelsHigh;
///     @property (assign) CGSize sizeInMillimeters;
///     @property (assign) unsigned int vendorID, productID, serialNum;
///     @end
///
///     @interface CGVirtualDisplayMode : NSObject
///     - (instancetype)initWithWidth:(unsigned int)width
///                            height:(unsigned int)height
///                       refreshRate:(double)refreshRate;
///     @end
///
///     @interface CGVirtualDisplaySettings : NSObject
///     @property (assign) unsigned int hiDPI;      // 1 = 2x backing
///     @property (copy)   NSArray<CGVirtualDisplayMode *> *modes;
///     @end
///
///     @interface CGVirtualDisplay : NSObject
///     - (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)d;
///     - (BOOL)applySettings:(CGVirtualDisplaySettings *)settings;
///     @property (readonly) unsigned int displayID;
///     @end
///
/// Everything unsafe is confined to `VirtualDisplay`; no other file needs to
/// know the SPI exists. A missing class or selector fails closed
/// (`isAvailable == false`), which is the plan's rollback path.
///
/// Findings that matter beyond the spike:
/// - A mode's width/height are **points**; `hiDPI = 1` makes the backing store
///   twice that. So 2560x1440 with `pointsPerPixel == 0.5` is 5120x2880 px.
/// - `applySettings:` returns YES even when the requested mode is above the
///   descriptor's max and the system silently falls back to 1920x1080. Every
///   apply is therefore verified by reading the display mode back.
/// - The display disappears when the last reference is released, so `destroy()`
///   only has to drop the object and wait for WindowServer to notice.
/// - No entitlement is involved; the process talks to WindowServer. Screen
///   Recording (TCC) is still needed to *capture* it, not to create it.
public final class VirtualDisplay {
    public static let maximumPixelsWide = 7680
    public static let maximumPixelsHigh = 4320
    /// Descriptor name shown in System Settings > Displays while the process
    /// is alive. Deliberately not the Mac's own name.
    public static let displayName = "Oyna Virtual Display"

    public enum DisplayError: Error, CustomStringConvertible {
        case unavailable(String)
        case rejected(String)
        case notApplied(expected: VirtualDisplaySize, actual: VirtualDisplaySize)
        case notActive(VirtualDisplaySize)
        case neverCameOnline
        case destroyed

        public var description: String {
            switch self {
            case .unavailable(let what): return "virtual display unavailable: \(what)"
            case .rejected(let what): return "virtual display rejected: \(what)"
            case .notApplied(let expected, let actual):
                return "virtual display did not switch to \(expected) (system kept \(actual))"
            case .notActive(let size):
                return "virtual display is at \(size) but never became active"
            case .neverCameOnline: return "virtual display never appeared in CGGetOnlineDisplayList"
            case .destroyed: return "virtual display has been destroyed"
            }
        }
    }

    private static let binding = SPIBinding()

    public static var isAvailable: Bool { binding.available }
    public static var unavailableReason: String? { binding.reason }

    /// Every display the WindowServer currently considers online.
    public static func displaysOnline() -> [CGDirectDisplayID] {
        var count: UInt32 = 0
        guard CGGetOnlineDisplayList(0, nil, &count) == .success, count > 0 else { return [] }
        var ids = [CGDirectDisplayID](repeating: 0, count: Int(count))
        guard CGGetOnlineDisplayList(count, &ids, &count) == .success else { return [] }
        return Array(ids.prefix(Int(count)))
    }

    public static func isOnline(_ id: CGDirectDisplayID) -> Bool {
        displaysOnline().contains(id)
    }

    private let spi: SPIBinding.Value
    private var object: AnyObject?
    /// Logical points, which is what the viewer asked for.
    public private(set) var size: VirtualDisplaySize
    /// Points per physical pixel: 0.5 is 2x Retina, 1.0 is 1x.
    public let pointsPerPixel: Double
    public private(set) var displayID: CGDirectDisplayID = 0

    /// `width`/`height` are logical points. `pointsPerPixel` is how much space
    /// one physical pixel covers, so 0.5 asks for a Retina (2x) backing store
    /// and 1.0 for 1x. The default is Retina, matching the plan's 2560x1440@2x.
    public static func create(width: Int,
                              height: Int,
                              pointsPerPixel: Double = 0.5) throws -> VirtualDisplay {
        try VirtualDisplay(width: width, height: height, pointsPerPixel: pointsPerPixel)
    }

    public init(width: Int, height: Int, pointsPerPixel: Double = 0.5) throws {
        guard Self.binding.available, let spi = Self.binding.value else {
            throw DisplayError.unavailable(Self.binding.reason ?? "SPI missing")
        }
        guard width >= 320, height >= 240,
              width <= Self.maximumPixelsWide, height <= Self.maximumPixelsHigh
        else {
            throw DisplayError.rejected("size \(width)x\(height) outside 320x240...\(Self.maximumPixelsWide)x\(Self.maximumPixelsHigh)")
        }
        guard pointsPerPixel == 0.5 || pointsPerPixel == 1.0 else {
            throw DisplayError.rejected("pointsPerPixel must be 0.5 (2x) or 1.0 (1x)")
        }

        self.spi = spi
        self.size = VirtualDisplaySize(width: width, height: height)
        self.pointsPerPixel = pointsPerPixel

        let backingWidth = Int((Double(width) / pointsPerPixel).rounded())
        let backingHeight = Int((Double(height) / pointsPerPixel).rounded())
        guard backingWidth <= Self.maximumPixelsWide, backingHeight <= Self.maximumPixelsHigh else {
            throw DisplayError.rejected("\(width)x\(height) at \(1 / pointsPerPixel)x is \(backingWidth)x\(backingHeight) px, over \(Self.maximumPixelsWide)x\(Self.maximumPixelsHigh)")
        }

        let requested = VirtualDisplaySize(width: width, height: height)

        // A 110 ppi panel size keeps the reported physical size plausible; the
        // system uses it for DPI hints and for the Displays pane.
        let millimeters = CGSize(width: Double(requested.width) * 25.4 / 110.0,
                                 height: Double(requested.height) * 25.4 / 110.0)

        let descriptor = spi.initObject(spi.allocate(spi.descriptorClass))
        set(descriptor, Self.displayName, forKey: "name")
        set(descriptor, Self.maximumPixelsWide, forKey: "maxPixelsWide")
        set(descriptor, Self.maximumPixelsHigh, forKey: "maxPixelsHigh")
        set(descriptor, NSValue(size: millimeters), forKey: "sizeInMillimeters")
        set(descriptor, 0x0A6E, forKey: "vendorID")
        set(descriptor, 0x0001, forKey: "productID")
        set(descriptor, 1, forKey: "serialNum")

        let allocated = spi.allocate(spi.displayClass)
        guard let created = spi.initWithDescriptor(allocated, descriptor) else {
            throw DisplayError.rejected("CGVirtualDisplay -initWithDescriptor: returned nil")
        }

        try apply(settings: settingsFor(requested), to: created)

        // `applySettings` starts WindowServer's work; the display appears a
        // moment later. Poll instead of sleeping a fixed amount.
        let deadline = Date().addingTimeInterval(3)
        while Date() < deadline {
            let id = spi.displayID(created)
            if id != 0, Self.displaysOnline().contains(id) {
                self.object = created
                self.displayID = id
                self.size = requested
                let bounds = CGDisplayBounds(id)
                let actual = VirtualDisplaySize(width: Int(bounds.width),
                                                height: Int(bounds.height))
                guard actual == requested else {
                    destroy()
                    throw DisplayError.notApplied(expected: requested, actual: actual)
                }
                guard CGDisplayIsActive(id) != 0 else {
                    destroy()
                    throw DisplayError.notActive(requested)
                }
                return
            }
            usleep(20_000)
        }
        throw DisplayError.neverCameOnline
    }

    /// The real capture size. A virtual display's logical size is whatever the
    /// mode was asked for (`CGDisplayPixelsWide` also reports points), and
    /// `pointsPerPixel` fixes the backing store, so this is deterministic. The
    /// CoreGraphics mode object is not used here: once the process has queried
    /// any mode before the virtual display exists, macOS serves a cached mode
    /// list that never includes the new display (see the S1 record).
    public var backingSize: VirtualDisplaySize {
        let width = Int((Double(size.width) / pointsPerPixel).rounded())
        let height = Int((Double(size.height) / pointsPerPixel).rounded())
        return VirtualDisplaySize(width: width, height: height)
    }

    public var isOnline: Bool {
        displayID != 0 && Self.displaysOnline().contains(displayID)
    }

    /// Switches the display to a new logical size. `applySettings:` answers YES
    /// for a clamped mode, so the live point size is read back: `CGDisplayBounds`
    /// is served from live WindowServer state, unlike the per-process mode cache.
    public func apply(size newSize: VirtualDisplaySize) throws {
        guard let object else { throw DisplayError.destroyed }
        guard newSize.width >= 320, newSize.height >= 240,
              newSize.width <= Self.maximumPixelsWide, newSize.height <= Self.maximumPixelsHigh
        else {
            throw DisplayError.rejected("size \(newSize) outside 320x240...\(Self.maximumPixelsWide)x\(Self.maximumPixelsHigh)")
        }
        let backingWidth = Int((Double(newSize.width) / pointsPerPixel).rounded())
        let backingHeight = Int((Double(newSize.height) / pointsPerPixel).rounded())
        guard backingWidth <= Self.maximumPixelsWide, backingHeight <= Self.maximumPixelsHigh else {
            throw DisplayError.rejected("\(newSize) at \(1 / pointsPerPixel)x is \(backingWidth)x\(backingHeight) px, over \(Self.maximumPixelsWide)x\(Self.maximumPixelsHigh)")
        }

        try apply(settings: settingsFor(newSize), to: object)

        // The live bounds are the truth. A rejected mode silently becomes
        // 1920x1080 while `applySettings:` still returns YES.
        let deadline = Date().addingTimeInterval(2)
        var actual = currentPointSize()
        while Date() < deadline {
            if actual == newSize, CGDisplayIsActive(displayID) != 0 {
                size = newSize
                return
            }
            usleep(20_000)
            actual = currentPointSize()
        }
        if actual == newSize {
            throw DisplayError.notActive(newSize)
        }
        throw DisplayError.notApplied(expected: newSize, actual: actual)
    }

    /// Drops the display. Idempotent; safe after a failed `create`.
    public func destroy() {
        guard object != nil else { return }
        let oldID = displayID
        // No local strong binding of `object`: the release has to happen now,
        // before the wait, or the display would only go away on return.
        object = nil
        displayID = 0
        guard oldID != 0 else { return }
        // WindowServer removes it asynchronously. Waiting here makes the leak
        // check and the "destroyed" log honest.
        let deadline = Date().addingTimeInterval(2)
        while Date() < deadline, Self.displaysOnline().contains(oldID) {
            usleep(20_000)
        }
    }

    deinit {
        destroy()
    }

    private func currentPointSize() -> VirtualDisplaySize {
        guard displayID != 0 else {
            return VirtualDisplaySize(width: 0, height: 0)
        }
        let bounds = CGDisplayBounds(displayID)
        return VirtualDisplaySize(width: Int(bounds.width), height: Int(bounds.height))
    }

    private func settingsFor(_ newSize: VirtualDisplaySize) throws -> AnyObject {
        let settings = spi.initObject(spi.allocate(spi.settingsClass))
        let hiDPI: UInt32 = pointsPerPixel < 1.0 ? 1 : 0
        set(settings, hiDPI, forKey: "hiDPI")
        guard let mode = spi.initWithMode(width: UInt32(newSize.width),
                                          height: UInt32(newSize.height),
                                          refreshRate: 60.0) else {
            throw DisplayError.rejected("CGVirtualDisplayMode init returned nil")
        }
        (settings as! NSObject).setValue([mode], forKey: "modes")
        return settings
    }

    private func apply(settings: AnyObject, to object: AnyObject) throws {
        guard spi.applySettings(object, settings) else {
            throw DisplayError.rejected("applySettings: returned NO")
        }
    }

    /// KVC on an ObjC SPI object; the keys were verified against the runtime
    /// (see the class dump in `SPIBinding`).
    private func set(_ object: AnyObject, _ value: Any, forKey key: String) {
        (object as! NSObject).setValue(value, forKey: key)
    }
}

// MARK: - Runtime binding

/// One bound copy of `objc_msgSend` and the four classes. Built once; when any
/// piece is missing the whole SPI is unavailable and the host falls back.
private final class SPIBinding {
    typealias AllocIMP = @convention(c) (AnyObject, Selector) -> Unmanaged<AnyObject>?
    typealias InitIMP = @convention(c) (AnyObject, Selector) -> Unmanaged<AnyObject>?
    typealias OneObjectIMP = @convention(c) (AnyObject, Selector, AnyObject) -> Unmanaged<AnyObject>?
    typealias ModeInitIMP = @convention(c) (AnyObject, Selector, UInt32, UInt32, Double) -> Unmanaged<AnyObject>?
    typealias ApplyIMP = @convention(c) (AnyObject, Selector, AnyObject) -> Bool
    typealias DisplayIDIMP = @convention(c) (AnyObject, Selector) -> UInt32

    let available: Bool
    let reason: String?
    let value: Value?

    struct Value {
        let descriptorClass: AnyClass
        let displayClass: AnyClass
        let settingsClass: AnyClass
        let modeClass: AnyClass
        let allocIMP: AllocIMP
        let initIMP: InitIMP
        let initWithDescriptorIMP: OneObjectIMP
        let initWithModeIMP: ModeInitIMP
        let applySettingsIMP: ApplyIMP
        let displayIDIMP: DisplayIDIMP

        func allocate(_ cls: AnyClass) -> AnyObject {
            guard let allocated = allocIMP(cls, NSSelectorFromString("alloc")) else {
                fatalError("CGVirtualDisplay SPI: -alloc returned nil")
            }
            // -alloc is +1; the caller passes the object to an -init whose
            // retained result takes ownership of that single +1.
            return allocated.takeUnretainedValue()
        }

        func initWithDescriptor(_ object: AnyObject, _ descriptor: AnyObject) -> AnyObject? {
            initWithDescriptorIMP(object,
                                  NSSelectorFromString("initWithDescriptor:"),
                                  descriptor)?.takeRetainedValue()
        }

        func initObject(_ object: AnyObject) -> AnyObject {
            guard let initialized = initIMP(object, NSSelectorFromString("init")) else {
                fatalError("CGVirtualDisplay SPI: -init returned nil")
            }
            return initialized.takeRetainedValue()
        }

        func initWithMode(width: UInt32, height: UInt32, refreshRate: Double) -> AnyObject? {
            let allocated = allocate(modeClass)
            return initWithModeIMP(allocated,
                                   NSSelectorFromString("initWithWidth:height:refreshRate:"),
                                   width, height, refreshRate)?.takeRetainedValue()
        }

        func applySettings(_ object: AnyObject, _ settings: AnyObject) -> Bool {
            applySettingsIMP(object, NSSelectorFromString("applySettings:"), settings)
        }

        func displayID(_ object: AnyObject) -> UInt32 {
            displayIDIMP(object, NSSelectorFromString("displayID"))
        }
    }

    init() {
        guard let handle = dlopen("/usr/lib/libobjc.A.dylib", RTLD_NOW),
              let symbol = dlsym(handle, "objc_msgSend")
        else {
            available = false
            reason = "libobjc/objc_msgSend missing"
            value = nil
            return
        }

        let names = ["CGVirtualDisplay", "CGVirtualDisplayDescriptor",
                     "CGVirtualDisplaySettings", "CGVirtualDisplayMode"]
        var classes: [String: AnyClass] = [:]
        for name in names {
            guard let cls = NSClassFromString(name) else {
                available = false
                reason = "\(name) class missing"
                value = nil
                return
            }
            classes[name] = cls
        }

        // A class that exists but lost a selector is the "SPI changed in an
        // update" case; fail closed instead of crashing mid-session.
        let required: [(String, String)] = [
            ("CGVirtualDisplayDescriptor", "setName:"),
            ("CGVirtualDisplayDescriptor", "setMaxPixelsWide:"),
            ("CGVirtualDisplayDescriptor", "setMaxPixelsHigh:"),
            ("CGVirtualDisplayDescriptor", "setSizeInMillimeters:"),
            ("CGVirtualDisplayDescriptor", "setVendorID:"),
            ("CGVirtualDisplayDescriptor", "setProductID:"),
            ("CGVirtualDisplayDescriptor", "setSerialNum:"),
            ("CGVirtualDisplay", "initWithDescriptor:"),
            ("CGVirtualDisplay", "applySettings:"),
            ("CGVirtualDisplay", "displayID"),
            ("CGVirtualDisplaySettings", "setHiDPI:"),
            ("CGVirtualDisplaySettings", "setModes:"),
            ("CGVirtualDisplayMode", "initWithWidth:height:refreshRate:"),
        ]
        for (className, selector) in required {
            guard let cls = classes[className],
                  class_getInstanceMethod(cls, NSSelectorFromString(selector)) != nil
            else {
                available = false
                reason = "\(className) -\(selector) missing"
                value = nil
                return
            }
        }

        guard let descriptor = classes["CGVirtualDisplayDescriptor"],
              let display = classes["CGVirtualDisplay"],
              let settings = classes["CGVirtualDisplaySettings"],
              let mode = classes["CGVirtualDisplayMode"]
        else {
            available = false
            reason = "class lookup"
            value = nil
            return
        }
        self.available = true
        self.reason = nil
        self.value = Value(
            descriptorClass: descriptor,
            displayClass: display,
            settingsClass: settings,
            modeClass: mode,
            allocIMP: unsafeBitCast(symbol, to: AllocIMP.self),
            initIMP: unsafeBitCast(symbol, to: InitIMP.self),
            initWithDescriptorIMP: unsafeBitCast(symbol, to: OneObjectIMP.self),
            initWithModeIMP: unsafeBitCast(symbol, to: ModeInitIMP.self),
            applySettingsIMP: unsafeBitCast(symbol, to: ApplyIMP.self),
            displayIDIMP: unsafeBitCast(symbol, to: DisplayIDIMP.self)
        )
    }
}
