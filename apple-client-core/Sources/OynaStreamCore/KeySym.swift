public enum KeySym {
    public static let backspace: UInt32 = 0xff08
    public static let tab: UInt32 = 0xff09
    public static let enter: UInt32 = 0xff0d
    public static let escape: UInt32 = 0xff1b
    public static let left: UInt32 = 0xff51
    public static let up: UInt32 = 0xff52
    public static let right: UInt32 = 0xff53
    public static let down: UInt32 = 0xff54
    public static let shift: UInt32 = 0xffe1
    public static let control: UInt32 = 0xffe3
    public static let command: UInt32 = 0xffe7
    public static let option: UInt32 = 0xffe9

    public static func text(_ text: String) -> [UInt32] {
        text.unicodeScalars.map { scalar in
            switch scalar.value {
            case 8, 127: backspace
            case 9: tab
            case 10, 13: enter
            case 27: escape
            case 0...255: scalar.value
            default: 0x0100_0000 | scalar.value
            }
        }
    }
}
