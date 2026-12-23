import OynaStreamCore
import SwiftUI
import UIKit

struct StreamSettingsView: View {
    @Bindable var session: ClientSession

    private var frameRates: [Int] {
        let maximum = max(30, UIScreen.main.maximumFramesPerSecond)
        var rates = [30]
        if maximum >= 60 { rates.append(60) }
        if maximum >= 90 { rates.append(90) }
        rates.append(maximum)
        if session.settings.fps <= maximum { rates.append(session.settings.fps) }
        // The policy never asks for frames the decoder cannot keep up with
        // (plan 08 M6). An unmeasured decoder is offered everything.
        return DecodeRate.offered(Array(Set(rates)).sorted(), ceiling: session.decodeCeiling)
    }

    private var profileDetail: LocalizedStringKey {
        switch session.settings.intent {
        case .saver: "Uses less data when your connection is limited."
        case .balanced: "Keeps text sharp while adapting to your connection."
        case .quality: "Uses more data to show fine detail."
        case .latency: "Prioritizes smooth motion over resolution."
        }
    }

    var body: some View {
        Section("Stream quality") {
            Toggle("Automatic quality", isOn: $session.settings.automaticQuality)
            Toggle("Respect Low Power Mode", isOn: $session.settings.respectLowPowerMode)
            if session.settings.automaticQuality {
                Picker("Profile", selection: $session.settings.intent) {
                    ForEach(StreamIntent.allCases) { intent in
                        Text(intent.name).tag(intent)
                    }
                }
                Text(profileDetail)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            } else {
                DisclosureGroup("Advanced") {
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
                    TextField("Bitrate ceiling (kbps)", value: $session.settings.bitrate,
                              format: .number.grouping(.never))
                        .keyboardType(.numberPad)
                    Text("The bitrate is a ceiling. Higher encoder quality spends it on detail; the host also lowers bitrate and resolution when receiver reports show sustained loss or decoder backlog.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                    Toggle("Adapt bitrate to local decode and thermal load", isOn: $session.settings.adaptiveQuality)
                }
            }
            Picker("Audio output", selection: Binding(
                get: { session.settings.audioOutput },
                set: { route in
                    session.settings.audioOutput = route
                    session.settings.audio = route.playsOnClient
                }
            )) {
                ForEach(AudioOutputRoute.allCases) { route in
                    Text(route.label).tag(route)
                }
            }
            Toggle("Reconnect automatically", isOn: $session.settings.automaticReconnect)
        }
        .onAppear {
            let maximum = max(30, UIScreen.main.maximumFramesPerSecond)
            if session.settings.fps > maximum {
                session.settings.fps = maximum
            }
            // A rate the decoder was measured below is not offered, so a
            // selection left over from another device would show nothing
            // selected. Step down to the best rate it can do.
            if let best = DecodeRate.best(frameRates, ceiling: session.decodeCeiling),
               session.settings.fps > best {
                session.settings.fps = best
            }
        }
    }
}
