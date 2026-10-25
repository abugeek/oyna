import SwiftUI
import UIKit

struct StreamSettingsView: View {
    @Bindable var session: ClientSession

    private var frameRates: [Int] {
        let maximum = UIScreen.main.maximumFramesPerSecond
        let supported = [30, 60, 90, 120].filter { $0 <= maximum }
        return supported.contains(session.settings.fps) ? supported : supported + [session.settings.fps]
    }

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
                ForEach(frameRates, id: \.self) { rate in
                    Text("\(rate) fps").tag(rate)
                }
            }
            Picker("Encoder quality", selection: $session.settings.quality) {
                Text("Efficient (CQ 60)").tag(60)
                Text("Balanced (CQ 72)").tag(72)
                Text("Sharp (CQ 84)").tag(84)
                Text("Maximum (CQ 92)").tag(92)
            }
            TextField("Bitrate ceiling (kbps)", value: $session.settings.bitrate, format: .number.grouping(.never))
                .keyboardType(.numberPad)
            Text("The bitrate is a ceiling. Higher encoder quality spends it on detail; the host also lowers bitrate and resolution when receiver reports show sustained loss or decoder backlog.")
                .font(.footnote)
                .foregroundStyle(.secondary)
            Toggle("Adapt bitrate to local decode and thermal load", isOn: $session.settings.adaptiveQuality)
            Toggle("Play host audio", isOn: $session.settings.audio)
            Toggle("Reconnect automatically", isOn: $session.settings.automaticReconnect)
        }
    }
}
