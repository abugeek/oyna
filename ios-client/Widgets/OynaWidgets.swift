import ActivityKit
import SwiftUI
import WidgetKit

@main
struct OynaWidgets: WidgetBundle {
    var body: some Widget {
        DevicesWidget()
        SessionLiveActivity()
    }
}

// MARK: - Devices on the Home Screen

struct DevicesEntry: TimelineEntry {
    let date: Date
    let devices: [SharedDevice]
}

struct DevicesProvider: TimelineProvider {
    func placeholder(in context: Context) -> DevicesEntry {
        DevicesEntry(date: .now, devices: [
            SharedDevice(id: UUID(), name: "Mac mini", lastUsed: .now),
            SharedDevice(id: UUID(), name: "Studio PC", lastUsed: nil),
        ])
    }

    func getSnapshot(in context: Context, completion: @escaping (DevicesEntry) -> Void) {
        let devices = SharedDevices.load()
        completion(devices.isEmpty ? placeholder(in: context) : DevicesEntry(date: .now, devices: devices))
    }

    /// The list only changes when the app saves a device, and the app asks
    /// WidgetKit to reload then, so the timeline never refreshes on its own.
    func getTimeline(in context: Context, completion: @escaping (Timeline<DevicesEntry>) -> Void) {
        completion(Timeline(entries: [DevicesEntry(date: .now, devices: SharedDevices.load())], policy: .never))
    }
}

struct DevicesWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "oyna.devices", provider: DevicesProvider()) { entry in
            DevicesWidgetView(entry: entry)
                .containerBackground(.fill.tertiary, for: .widget)
        }
        .configurationDisplayName(String(localized: "Devices"))
        .description(String(localized: "Open a saved device with one tap."))
        .supportedFamilies([.systemSmall, .systemMedium, .accessoryRectangular])
    }
}

struct DevicesWidgetView: View {
    let entry: DevicesEntry
    @Environment(\.widgetFamily) private var family

    var body: some View {
        if entry.devices.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                Image(systemName: "desktopcomputer")
                Text("Add a device in Oyna")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
        } else {
            switch family {
            case .systemSmall, .accessoryRectangular:
                single(entry.devices[0])
            default:
                grid
            }
        }
    }

    private func single(_ device: SharedDevice) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Image(systemName: "desktopcomputer")
                .font(.title2)
            Spacer(minLength: 0)
            Text(device.name)
                .font(.headline)
                .lineLimit(2)
            Text("Tap to open")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .widgetURL(SharedDevices.openURL(for: device.id))
    }

    private var grid: some View {
        let columns = [GridItem(.flexible()), GridItem(.flexible())]
        return LazyVGrid(columns: columns, spacing: 8) {
            ForEach(entry.devices.prefix(4)) { device in
                Link(destination: SharedDevices.openURL(for: device.id)) {
                    HStack(spacing: 6) {
                        Image(systemName: "desktopcomputer")
                        Text(device.name)
                            .font(.subheadline.weight(.medium))
                            .lineLimit(1)
                        Spacer(minLength: 0)
                    }
                    .padding(10)
                    .background(.quaternary, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
            }
        }
    }
}

// MARK: - The open session, live

struct SessionLiveActivity: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: SessionActivityAttributes.self) { context in
            HStack(spacing: 12) {
                Image(systemName: "desktopcomputer")
                    .font(.title2)
                VStack(alignment: .leading, spacing: 2) {
                    Text(context.attributes.deviceName)
                        .font(.headline)
                    Text(status(context.state))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Text(context.attributes.startedAt, style: .timer)
                    .font(.body.monospacedDigit())
                    .multilineTextAlignment(.trailing)
                    .frame(maxWidth: 70)
            }
            .padding()
            .widgetURL(SharedDevices.openURL(for: context.attributes.deviceID))
        } dynamicIsland: { context in
            DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    Image(systemName: "desktopcomputer")
                }
                DynamicIslandExpandedRegion(.center) {
                    Text(context.attributes.deviceName)
                        .font(.headline)
                        .lineLimit(1)
                }
                DynamicIslandExpandedRegion(.trailing) {
                    Text(context.attributes.startedAt, style: .timer)
                        .monospacedDigit()
                        .frame(maxWidth: 60)
                }
                DynamicIslandExpandedRegion(.bottom) {
                    Text(status(context.state))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            } compactLeading: {
                Image(systemName: context.state.isLive ? "desktopcomputer" : "arrow.triangle.2.circlepath")
            } compactTrailing: {
                Text(context.attributes.startedAt, style: .timer)
                    .monospacedDigit()
                    .frame(maxWidth: 44)
            } minimal: {
                Image(systemName: "desktopcomputer")
            }
            .widgetURL(SharedDevices.openURL(for: context.attributes.deviceID))
        }
    }

    private func status(_ state: SessionActivityAttributes.ContentState) -> String {
        state.isLive ? String(localized: "Connected") : String(localized: "Reconnecting…")
    }
}
