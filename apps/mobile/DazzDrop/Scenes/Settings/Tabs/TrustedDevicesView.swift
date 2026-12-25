import SwiftUI

/// DazzDrop-only pinned device trust management (`specs/clients/mobile.md` §6.1).
public struct TrustedDevicesView: View {
  @EnvironmentObject private var appState: AppState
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
              Text("扫码或短码配对新设备")
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
              Text("仅限 DazzDrop 协议建立端到端密钥钉扎信任")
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
        Section("已信任设备") {
          ForEach(trustedDevices) { record in
            trustRow(record)
          }
        }
      }

      if !otherDevices.isEmpty {
        Section("未信任与已屏蔽") {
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
            Text("尚无已配对的 DazzDrop 设备")
              .font(.subheadline.weight(.semibold))
              .foregroundColor(palette.fg)
            Text("完成二维码或短码配对后，设备公钥将钉扎在此列表。")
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
    .navigationTitle("信任设备")
    .toolbarTitleDisplayMode(.inline)
    .confirmationDialog(
      "屏蔽「\(pendingBlockTarget?.displayName ?? "")」将立即中断与该设备进行中的传输并静默拒收其后续请求。",
      isPresented: Binding(
        get: { pendingBlockTarget != nil },
        set: { if !$0 { pendingBlockTarget = nil } }
      ),
      titleVisibility: .visible
    ) {
      if let target = pendingBlockTarget {
        Button("确认屏蔽", role: .destructive) {
          appState.setTrustLevel(peerId: target.id, level: .blocked)
          pendingBlockTarget = nil
        }
      }
      Button("取消", role: .cancel) {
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
                Text("设为已信任")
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
                Text("取消信任")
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
                Text("屏蔽此设备")
              } icon: {
                MobileSymbol.handBlock.image
              }
            }
          }
          Divider()
          Button {
            PlatformClipboard.copy(record.keyFingerprint)
            appState.showToast("已复制设备指纹", icon: .copy)
          } label: {
            Label {
              Text("复制密钥指纹")
            } icon: {
              MobileSymbol.copy.image
            }
          }
          Button(role: .destructive) {
            appState.removeTrustRecord(id: record.id)
          } label: {
            Label {
              Text("移除记录")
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

      Text("指纹：\(record.keyFingerprint)")
        .font(.caption2.monospaced())
        .foregroundColor(palette.fgTertiary)
    }
    .padding(.vertical, 4)
    .listRowBackground(palette.cell)
  }

  private func statusBadge(for level: TrustLevel) -> some View {
    switch level {
    case .trusted:
      MobileStatusPill("已信任", foreground: palette.successFg, background: palette.successSurface)
    case .untrusted:
      MobileStatusPill("未信任", foreground: palette.fgSecondary, background: palette.fill)
    case .blocked:
      MobileStatusPill("已屏蔽", foreground: palette.dangerFg, background: palette.dangerSurface)
    }
  }
}
