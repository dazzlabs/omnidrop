import SwiftUI

public struct SettingsView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  @State private var showingRenameAlert = false
  @State private var renameDraft = ""

  public init() {}

  private var enabledAdaptersSummary: String {
    let activeCount = appState.adapters.filter(\.enabled).count
    return "\(activeCount)/\(appState.adapters.count) 已启用"
  }

  private var trustedCountSummary: String {
    let count = appState.trustRecords.filter { $0.trustLevel == .trusted }.count
    return "\(count) 台已信任"
  }

  public var body: some View {
    List {
      // Group 1: Device Identity & Visibility
      Section {
        Button {
          renameDraft = appState.deviceDisplayName
          showingRenameAlert = true
        } label: {
          settingsRow(
            icon: .phone,
            iconBg: palette.accent,
            iconFg: palette.onAccent,
            title: "设备名称",
            value: appState.deviceDisplayName
          )
        }
        .listRowBackground(palette.cell)

        NavigationLink(value: MobileSettingsRoute.visibility) {
          settingsRow(
            icon: .people,
            iconBg: Color.rgbHex(0x008A79),
            title: "谁能与您分享内容",
            value: appState.persistentVisibilitySummary
          )
        }
        .listRowBackground(palette.cell)

        Button {
          PlatformClipboard.copy(appState.localFingerprint)
          appState.showToast("已复制本机设备指纹", icon: .key)
        } label: {
          settingsRow(
            icon: .key,
            iconBg: Color.rgbHex(0x64748B),
            title: "本机指纹",
            value: String(appState.localFingerprint.prefix(11))
          )
        }
        .listRowBackground(palette.cell)
      } header: {
        sectionHeader("本机身份与可见性")
      }

      // Group 2: Multi-Protocol Interop & Trust
      Section {
        NavigationLink(value: MobileSettingsRoute.protocols) {
          settingsRow(
            icon: .proximity,
            iconBg: Color.rgbHex(0x2563EB),
            title: "互通协议",
            value: enabledAdaptersSummary
          )
        }
        .listRowBackground(palette.cell)

        NavigationLink(value: MobileSettingsRoute.trustedDevices) {
          settingsRow(
            icon: .shieldCheck,
            iconBg: palette.success,
            title: "信任设备",
            value: trustedCountSummary
          )
        }
        .listRowBackground(palette.cell)
      } header: {
        sectionHeader("协议与安全")
      }

      // Group 3: Appearance & Transfer Storage
      Section {
        NavigationLink(value: MobileSettingsRoute.appearance) {
          settingsRow(
            icon: .colorFilled,
            iconBg: Color.rgbHex(0xD97706),
            title: "外观",
            value: appState.themeFamily.title
          )
        }
        .listRowBackground(palette.cell)

        NavigationLink(value: MobileSettingsRoute.transferStorage) {
          settingsRow(
            icon: .storageFilled,
            iconBg: Color.rgbHex(0x0D9488),
            title: "传输与存储",
            value: appState.conflictPolicy.displayName
          )
        }
        .listRowBackground(palette.cell)
      } header: {
        sectionHeader("偏好设置")
      }

      // Group 4: Support & Demo Tools
      Section {
        NavigationLink(value: MobileSettingsRoute.recentFiles) {
          settingsRow(
            icon: .folder,
            iconBg: Color.rgbHex(0x4F46E5),
            title: "近期的文件",
            value: "\(appState.transferHistory.count) 条"
          )
        }
        .listRowBackground(palette.cell)

        NavigationLink(value: MobileSettingsRoute.about) {
          settingsRow(
            icon: .infoFilled,
            iconBg: Color.rgbHex(0x2563EB),
            title: "关于与演示",
            value: "v\(SampleData.appVersion)"
          )
        }
        .listRowBackground(palette.cell)
      } header: {
        sectionHeader("支持")
      } footer: {
        Text("OmniDrop 会通过局域网与近场无线发现附近设备，所有设备密钥与信任关系均保存在本机。")
          .font(.footnote)
          .foregroundColor(palette.fgMuted)
          .padding(.top, 4)
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    #if os(iOS)
      .listSectionSpacing(10)
      .contentMargins(.top, 6, for: .scrollContent)
      .environment(\.defaultMinListHeaderHeight, 22)
    #endif
    .navigationTitle("设置")
    .toolbarTitleDisplayMode(.inline)
    .alert("修改设备名称", isPresented: $showingRenameAlert) {
      TextField("设备名称", text: $renameDraft)
      Button("保存") {
        let trimmed = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
          appState.deviceDisplayName = trimmed
          appState.showToast("设备名称已更新")
        }
      }
      Button("取消", role: .cancel) {}
    } message: {
      Text("附近设备在发现或接收时会看到这个名称。")
    }
  }

  private func sectionHeader(_ title: String) -> some View {
    Text(title)
      .font(.footnote.weight(.medium))
      .foregroundColor(palette.fgMuted)
      .textCase(nil)
  }

  private func settingsRow(
    icon: MobileSymbol,
    iconBg: Color,
    iconFg: Color = .white,
    title: String,
    value: String? = nil
  ) -> some View {
    HStack(spacing: 12) {
      MobileSettingsIconBadge(icon: icon, background: iconBg, foreground: iconFg)
      Text(title)
        .foregroundColor(palette.fg)
      Spacer(minLength: 8)
      if let value, !value.isEmpty {
        Text(value)
          .font(.subheadline)
          .foregroundColor(palette.fgMuted)
          .lineLimit(1)
      }
    }
  }
}
