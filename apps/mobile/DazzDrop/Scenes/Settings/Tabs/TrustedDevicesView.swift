import SwiftUI

/// DazzDrop-only pinned device trust management (`specs/clients/mobile.md` §6.1).
public struct TrustedDevicesView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.mobilePalette) private var palette

  @State private var pendingBlockTarget: MockTrustRecord?

  public init() {}

  private var trustedDevices: [MockTrustRecord] {
    appState.trustRecords.filter { $0.trustLevel == .trusted }
  }

  private var otherDevices: [MockTrustRecord] {
    appState.trustRecords.filter { $0.trustLevel != .trusted }
  }

  public var body: some View {
    List {
      Section {
        Button {
          appState.showingPairingSheet = true
        } label: {
          HStack(spacing: 12) {
            MobileSettingsIconBadge(
              icon: .scan,
              background: palette.accent,
              foreground: palette.onAccent
            )
            VStack(alignment: .leading, spacing: 2) {
              Text(LocaleKeys.trusted.pairNew.title.tr())
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
              Text(LocaleKeys.trusted.pairNew.subtitle.tr())
                .font(.caption)
                .foregroundColor(palette.fgMuted)
            }
            Spacer()
            MobileIcon(.chevronRight, size: 13)
              .foregroundColor(palette.fgFaint)
          }
        }
        .listRowBackground(palette.cell)
      }

      if !trustedDevices.isEmpty {
        Section(LocaleKeys.trusted.section.trusted.tr()) {
          ForEach(trustedDevices) { record in
            trustRow(record)
          }
        }
      }

      if !otherDevices.isEmpty {
        Section(LocaleKeys.trusted.section.other.tr()) {
          ForEach(otherDevices) { record in
            trustRow(record)
          }
        }
      }

      if appState.trustRecords.isEmpty {
        Section {
          VStack(spacing: 8) {
            MobileIcon(.shieldCheck, size: 28)
              .foregroundColor(palette.fgFaint)
            Text(LocaleKeys.trusted.empty.title.tr())
              .font(.subheadline.weight(.semibold))
              .foregroundColor(palette.fg)
            Text(LocaleKeys.trusted.empty.subtitle.tr())
              .font(.caption)
              .foregroundColor(palette.fgMuted)
              .multilineTextAlignment(.center)
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 28)
          .listRowBackground(palette.cell)
        }
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    .navigationTitle(LocaleKeys.trusted.title.tr())
    .toolbarTitleDisplayMode(.inline)
    .confirmationDialog(
      LocaleKeys.trusted.blockDialog.message.tr(pendingBlockTarget?.displayName ?? ""),
      isPresented: Binding(
        get: { pendingBlockTarget != nil },
        set: { if !$0 { pendingBlockTarget = nil } }
      ),
      titleVisibility: .visible
    ) {
      if let target = pendingBlockTarget {
        Button(LocaleKeys.trusted.blockDialog.confirm.tr(), role: .destructive) {
          appState.setTrustLevel(peerId: target.id, level: .blocked)
          pendingBlockTarget = nil
        }
      }
      Button(LocaleKeys.common.cancel.tr(), role: .cancel) {
        pendingBlockTarget = nil
      }
    }
  }

  private func trustRow(_ record: MockTrustRecord) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 12) {
        Circle()
          .fill(palette.fill)
          .frame(width: 40, height: 40)
          .overlay {
            MobileIcon(record.formFactor.symbol, size: 17)
              .foregroundColor(palette.fg)
          }

        VStack(alignment: .leading, spacing: 2) {
          HStack(spacing: 6) {
            Text(record.displayName)
              .font(.subheadline.weight(.semibold))
              .foregroundColor(palette.fg)

            statusBadge(for: record.trustLevel)
          }

          Text("\(record.pairedVia) · \(record.lastVerifiedLabel)")
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }

        Spacer()

        Menu {
          if record.trustLevel != .trusted {
            Button {
              appState.setTrustLevel(peerId: record.id, level: .trusted)
            } label: {
              Label {
                Text(LocaleKeys.trusted.action.markTrusted.tr())
              } icon: {
                MobileSymbol.shieldCheck.image
              }
            }
          }
          if record.trustLevel != .untrusted {
            Button {
              appState.setTrustLevel(peerId: record.id, level: .untrusted)
            } label: {
              Label {
                Text(LocaleKeys.trusted.action.untrust.tr())
              } icon: {
                MobileSymbol.shieldSlash.image
              }
            }
          }
          if record.trustLevel != .blocked {
            Button(role: .destructive) {
              pendingBlockTarget = record
            } label: {
              Label {
                Text(LocaleKeys.trusted.action.block.tr())
              } icon: {
                MobileSymbol.handBlock.image
              }
            }
          }
          Divider()
          Button {
            PlatformClipboard.copy(record.keyFingerprint)
            appState.showToast(LocaleKeys.toast.peerFpCopied.tr(), icon: .copy)
          } label: {
            Label {
              Text(LocaleKeys.trusted.action.copyFp.tr())
            } icon: {
              MobileSymbol.copy.image
            }
          }
          Button(role: .destructive) {
            appState.removeTrustRecord(id: record.id)
          } label: {
            Label {
              Text(LocaleKeys.trusted.action.remove.tr())
            } icon: {
              MobileSymbol.delete.image
            }
          }
        } label: {
          MobileIcon(.chevronDown, size: 13)
            .foregroundColor(palette.fgMuted)
            .frame(width: 32, height: 32)
            .background(palette.fill, in: Circle())
        }
      }

      Text(LocaleKeys.trusted.fingerprintPrefix.tr(record.keyFingerprint))
        .font(.caption2.monospaced())
        .foregroundColor(palette.fgTertiary)
    }
    .padding(.vertical, 4)
    .listRowBackground(palette.cell)
  }

  private func statusBadge(for level: TrustLevel) -> some View {
    switch level {
    case .trusted:
      MobileStatusPill(
        level.displayName, foreground: palette.successFg, background: palette.successSurface)
    case .untrusted:
      MobileStatusPill(level.displayName, foreground: palette.fgSecondary, background: palette.fill)
    case .blocked:
      MobileStatusPill(
        level.displayName, foreground: palette.dangerFg, background: palette.dangerSurface)
    }
  }
}
