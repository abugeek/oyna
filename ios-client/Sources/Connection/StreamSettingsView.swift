import SwiftUI

struct StreamSettingsView: View {
    @Bindable var session: ClientSession

    var body: some View {
        Section("Stream quality") {
            Picker("Resolution", selection: $session.settings.width) {
                Text("720p").tag(1280)
                Text("1080p").tag(1920)
                Text("1440p").tag(2560)
            }
            .onChange(of: session.settings.width) {
                session.settings.height = session.settings.width * 9 / 16
            }
            Picker("Maximum frame rate", selection: $session.settings.fps) {
                Text("30 fps").tag(30)
                Text("60 fps").tag(60)
                Text("120 fps").tag(120)
            }
            TextField("Bitrate ceiling (kbps)", value: $session.settings.bitrate, format: .number.grouping(.never))
                .keyboardType(.numberPad)
            Toggle("Adapt quality to network and device load", isOn: $session.settings.adaptiveQuality)
            Toggle("Play host audio", isOn: $session.settings.audio)
            Toggle("Reconnect automatically", isOn: $session.settings.automaticReconnect)
        }
    }
}
