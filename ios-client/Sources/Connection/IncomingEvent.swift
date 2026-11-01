import Foundation

enum IncomingEvent: Sendable {
    case tcp(Data)
    case udp(Data)
    case tick
}
