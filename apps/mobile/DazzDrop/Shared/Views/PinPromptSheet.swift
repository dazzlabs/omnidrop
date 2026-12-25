import SwiftUI

/// Handles both outbound LocalSend receive-PIN entry and local LocalSend PIN configuration.
public struct PinPromptSheet: View {
  public enum Mode {
    case outboundTransfer(MockPinRetryContext)
    case configureLocalSend
  }

  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  public let mode: Mode

  @State private var pinInput = ""
  @State private var requirePinToggle = false

  public init(mode: Mode) {
    self.mode = mode
  }

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          switch mode {
          case .outboundTransfer(let context):
            outboundContent(context)
          case .configureLocalSend:
            configureContent
          }
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle(navigationTitle)
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton {
            if case .outboundTransfer = mode {
              appState.pendingPinRetry = nil
            }
            dismiss()
          }
        }
      }
      .onAppear {
        if case .configureLocalSend = mode,
          let localSend = appState.adapter(for: .localsend)
        {
          requirePinToggle = localSend.requirePin
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private var navigationTitle: String {
    switch mode {
    case .outboundTransfer: LocaleKeys.pin.title.outbound.tr()
    case .configureLocalSend: LocaleKeys.pin.title.configure.tr()
    }
  }

  private func outboundContent(_ context: MockPinRetryContext) -> some View {
    VStack(alignment: .leading, spacing: 14) {
      MobileConcentricCard {
        VStack(alignment: .leading, spacing: 12) {
          HStack(spacing: 10) {
            MobileIcon(.lock, size: 19)
              .foregroundColor(palette.accentText)
            VStack(alignment: .leading, spacing: 2) {
              Text(LocaleKeys.pin.outbound.heading.tr(context.peer.displayName))
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
              Text(LocaleKeys.pin.outbound.subtitle.tr())
                .font(.caption)
                .foregroundColor(palette.fgMuted)
            }
          }

          SecureField(LocaleKeys.pin.outbound.placeholder.tr(), text: $pinInput)
            .textFieldStyle(.roundedBorder)
            .mobileNoAutocapitalization()

          if let error = context.errorMessage {
            Text(error)
              .font(.caption)
              .foregroundColor(palette.dangerFg)
          }
        }
        .padding(16)
      }

      Button {
        let code = pinInput.trimmingCharacters(in: .whitespacesAndNewlines)
        pinInput = ""
        appState.startMockSend(
          to: context.peer,
          protocolKind: context.protocolKind,
          verificationPin: code
        )
      } label: {
        Text(LocaleKeys.pin.outbound.submit.tr())
          .font(.body.weight(.semibold))
          .foregroundColor(
            pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
              ? palette.fgMuted : palette.onAccent
          )
          .frame(maxWidth: .infinity, minHeight: 48)
          .background(
            pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
              ? palette.fillStrong : palette.accent,
            in: Capsule()
          )
      }
      .buttonStyle(.plain)
      .disabled(pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }
  }

  private var configureContent: some View {
    let adapter = appState.adapter(for: .localsend)
    let needsInitialPin =
      requirePinToggle && !(adapter?.pinConfigured ?? false)
      && pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty

    return VStack(alignment: .leading, spacing: 14) {
      MobileConcentricCard {
        VStack(alignment: .leading, spacing: 14) {
          Toggle(isOn: $requirePinToggle) {
            VStack(alignment: .leading, spacing: 2) {
              Text(LocaleKeys.pin.config.toggle.tr())
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
              Text(
                adapter?.pinConfigured == true
                  ? LocaleKeys.pin.config.statusSet.tr() : LocaleKeys.pin.config.statusUnset.tr()
              )
              .font(.caption)
              .foregroundColor(palette.fgMuted)
            }
          }
          .tint(palette.accent)

          if requirePinToggle {
            Divider()
            SecureField(
              adapter?.pinConfigured == true
                ? LocaleKeys.pin.config.placeholderKeep.tr()
                : LocaleKeys.pin.config.placeholderNew.tr(),
              text: $pinInput
            )
            .textFieldStyle(.roundedBorder)
            .mobileNoAutocapitalization()

            Text(LocaleKeys.pin.config.securityNote.tr())
              .font(.caption2)
              .foregroundColor(palette.fgMuted)
          }
        }
        .padding(16)
      }

      Button {
        appState.updateLocalSendPin(requirePin: requirePinToggle, newPin: pinInput)
        dismiss()
      } label: {
        Text(LocaleKeys.pin.config.save.tr())
          .font(.body.weight(.semibold))
          .foregroundColor(needsInitialPin ? palette.fgMuted : palette.onAccent)
          .frame(maxWidth: .infinity, minHeight: 48)
          .background(needsInitialPin ? palette.fillStrong : palette.accent, in: Capsule())
      }
      .buttonStyle(.plain)
      .disabled(needsInitialPin)
    }
  }
}
