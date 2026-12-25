import SwiftUI

/// English-only Developer Tools sheet opened by 10 taps on Settings -> About -> Version.
struct DeveloperToolsSheetView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  var body: some View {
    NavigationStack {
      List {
        Section {
          Button("Simulate OmniDrop Incoming Offer") {
            dismiss()
            appState.simulateIncomingOffer(protocolKind: .omnidrop)
          }
          .listRowBackground(palette.cell)

          Button("Simulate Quick Share Incoming Offer (With Code)") {
            dismiss()
            appState.simulateIncomingOffer(protocolKind: .quickShare)
          }
          .listRowBackground(palette.cell)

          Button("Simulate AirDrop Incoming Offer") {
            dismiss()
            appState.simulateIncomingOffer(protocolKind: .airdrop)
          }
          .listRowBackground(palette.cell)

          Button("Simulate LocalSend Incoming Offer") {
            dismiss()
            appState.simulateIncomingOffer(protocolKind: .localsend)
          }
          .listRowBackground(palette.cell)
        } header: {
          Text("Incoming Transfer Simulation")
        } footer: {
          Text(
            "Triggers sample incoming offers across protocols to verify confirmation, verification codes, and auto-accept policies."
          )
        }

        Section("Security & Session Simulation") {
          Button("Trigger Key Mismatch Security Alert") {
            dismiss()
            appState.simulateKeyMismatchAlert()
          }
          .foregroundColor(palette.dangerFg)
          .listRowBackground(palette.cell)

          Button("Trigger Pairing SAS Challenge") {
            dismiss()
            appState.showingPairingSheet = true
            appState.startMockPairing(codeOrPayload: "OD-739-412")
          }
          .listRowBackground(palette.cell)

          Button("Simulate Browser Guest Join Request") {
            if appState.activeWebSession == nil {
              appState.startMockWebSession(mode: .receiveFromWeb)
            }
            appState.simulateWebGuestJoinRequest()
            dismiss()
          }
          .listRowBackground(palette.cell)
        }

        Section("UI & Sample State") {
          Button("Restore Send Interop Banner") {
            appState.interopBannerDismissed = false
            dismiss()
          }
          .listRowBackground(palette.cell)

          Button("Reset Mobile Sample State", role: .destructive) {
            appState.resetSampleState()
            dismiss()
          }
          .listRowBackground(palette.cell)
        }
      }
      .listStyle(.insetGrouped)
      .mobileGroupedListCanvas(palette.grouped)
      .navigationTitle("Developer Tools")
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton("Close") { dismiss() }
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }
}
