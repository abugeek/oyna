import Foundation

public enum RetryPolicy {
    public static func delay(attempt: Int) -> Duration {
        .seconds(min(15, 1 << min(4, max(0, attempt))))
    }
}
