import SwiftUI

/// Floating Drop Shelf (`drop_shelf`) for multi-item `draft` staging, drag-and-drop,
/// per-transfer protocol selection, live `ProtocolAdapterCapabilities` precheck, and send / share-to-web.
struct DropShelfView: View {
  @ObservedObject var store: RuntimeStore

  @State private var selectedTargetDeviceId: String? = nil
  @State private var selectedWebSessionId: String? = nil
  @State private var selectedProtocol: ProtocolKind = .dazzdrop
  @State private var isDropTargeted: Bool = false
  @State private var showTextSheet: Bool = false
  @State private var textInput: String = ""
  @State private var isSubmitting: Bool = false

  private var selectedDevice: Device? {
    if let id = selectedTargetDeviceId,
      let found = store.onlineDevices.first(where: { $0.deviceId == id })
    {
      return found
    }
    if let globalId = store.selectedDeviceId,
      let found = store.onlineDevices.first(where: { $0.deviceId == globalId })
    {
      return found
    }
    return store.onlineDevices.first
  }

  private var pairedWebSessions: [WebSession] {
    store.activeWebSessions.filter { $0.state == .paired }
  }

  private var draftItems: [TransferItem] {
    store.activeDraft?.items ?? []
  }

  private var capabilityPrecheck: CapabilityPrecheckResult {
    guard selectedWebSessionId == nil else {
      return store.precheckCapability(
        itemKinds: draftItems.map(\.kind),
        maxItemBytes: draftItems.map(\.sizeBytes).max() ?? 0,
        proto: .dazzdrop
      )
    }
    return store.precheckCapability(
      itemKinds: draftItems.map(\.kind),
      maxItemBytes: draftItems.map(\.sizeBytes).max() ?? 0,
      proto: selectedProtocol,
      device: selectedDevice
    )
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      headerBar
      dropZoneAndItems
      addButtonsRow
      Divider()
      targetAndProtocolPicker
      precheckBanner
      footerActions
    }
    .padding(16)
    .frame(width: DesignTokens.dropShelfWidth)
    .frame(minHeight: 440)
    .background(DesignTokens.surfaceStage)
    .onAppear { syncTargetDefaults() }
    .onChange(of: store.onlineDevices.count) { _ in syncTargetDefaults() }
    .onChange(of: selectedTargetDeviceId) { _ in
      if let dev = selectedDevice {
        selectedProtocol = store.activeDraft?.targetProtocol ?? dev.preferredProtocol
      }
    }
    .sheet(isPresented: $showTextSheet) {
      textInputSheet
    }
  }

  private var headerBar: some View {
    HStack {
      HStack(spacing: 8) {
        Image(systemName: "tray.full.fill")
          .foregroundColor(DesignTokens.brandPrimary)
        Text("悬浮投放架")
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
      }
      Spacer()
      if let draft = store.activeDraft {
        Text("\(draft.itemCount) 项 · \(DazzDropFormatter.bytes(draft.totalBytes))")
          .font(.caption.monospacedDigit())
          .foregroundColor(DesignTokens.brandAccent)
          .padding(.horizontal, 8)
          .padding(.vertical, 3)
          .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 999))
      }
    }
  }

  private var dropZoneAndItems: some View {
    Group {
      if let draft = store.activeDraft, draft.itemCount > 0 {
        ScrollView {
          VStack(spacing: 6) {
            ForEach(draftItems) { item in
              HStack(spacing: 8) {
                Image(systemName: item.kind.symbolName)
                  .font(.caption)
                  .foregroundColor(DesignTokens.brandPrimary)
                VStack(alignment: .leading, spacing: 1) {
                  Text(item.name)
                    .font(.caption.weight(.medium))
                    .foregroundColor(DesignTokens.inkPrimary)
                    .lineLimit(1)
                  HStack(spacing: 6) {
                    Text(DazzDropFormatter.bytes(item.sizeBytes))
                      .font(.caption2.monospacedDigit())
                      .foregroundColor(DesignTokens.inkMuted)
                    if item.isClipboardSnapshot {
                      Text("剪贴板")
                        .font(.caption2)
                        .foregroundColor(DesignTokens.brandAccent)
                    }
                  }
                }
                Spacer()
                Button {
                  Task { await store.removeDraftItem(itemId: item.itemId) }
                } label: {
                  Image(systemName: "xmark.circle.fill")
                    .font(.caption)
                    .foregroundColor(DesignTokens.inkMuted)
                }
                .buttonStyle(.plain)
              }
              .padding(8)
              .background(DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: 8))
              .overlay(
                RoundedRectangle(cornerRadius: 8)
                  .stroke(DesignTokens.borderSubtle, lineWidth: 1)
              )
            }
          }
        }
        .frame(maxHeight: 165)
      } else {
        VStack(spacing: 8) {
          Image(systemName: "arrow.down.doc.fill")
            .font(.system(size: 26))
            .foregroundColor(
              isDropTargeted ? DesignTokens.brandPrimary : DesignTokens.inkMuted.opacity(0.6)
            )
          Text(isDropTargeted ? "松开即可加入暂存" : "拖入文件、文件夹或文本")
            .font(.subheadline.weight(.medium))
            .foregroundColor(isDropTargeted ? DesignTokens.brandAccent : DesignTokens.inkPrimary)
          Text("支持从多个窗口分次收集，统一选定目标与协议后发出")
            .font(.caption2)
            .foregroundColor(DesignTokens.inkMuted)
            .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .frame(height: 120)
        .background(
          isDropTargeted ? DesignTokens.brandTint : DesignTokens.surfaceSoft,
          in: RoundedRectangle(cornerRadius: 10)
        )
        .overlay(
          RoundedRectangle(cornerRadius: 10)
            .stroke(
              isDropTargeted ? DesignTokens.brandPrimary : DesignTokens.borderSubtle,
              style: StrokeStyle(lineWidth: 1.2, dash: [5, 3])
            )
        )
      }
    }
    .modifier(
      DeviceDropModifier(isTargeted: $isDropTargeted, disabled: false) { items in
        Task { await store.stageItemsInDraft(items) }
      }
    )
  }

  private var addButtonsRow: some View {
    HStack(spacing: 6) {
      Button {
        let items = DesktopPlatformServices.pickFiles()
        if !items.isEmpty { Task { await store.stageItemsInDraft(items) } }
      } label: {
        Label("文件", systemImage: "doc.badge.plus")
          .font(.caption)
      }
      .controlSize(.small)

      Button {
        let items = DesktopPlatformServices.pickFolders()
        if !items.isEmpty { Task { await store.stageItemsInDraft(items) } }
      } label: {
        Label("文件夹", systemImage: "folder.badge.plus")
          .font(.caption)
      }
      .controlSize(.small)

      Button {
        textInput = ""
        showTextSheet = true
      } label: {
        Label("文本", systemImage: "text.bubble")
          .font(.caption)
      }
      .controlSize(.small)

      Button {
        switch DesktopPlatformServices.readClipboardSnapshotOnce() {
        case .empty:
          store.bannerNotice = BannerNotice(
            tone: .info,
            title: "剪贴板为空",
            message: "当前剪贴板没有可粘贴的文本、链接或文件。",
            action: .none
          )
        case .items(let items):
          Task { await store.stageItemsInDraft(items) }
        }
      } label: {
        Label("粘贴", systemImage: "doc.on.clipboard")
          .font(.caption)
      }
      .controlSize(.small)

      Spacer()
    }
  }

  private var targetAndProtocolPicker: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack {
        Text("目标设备")
          .font(.caption.weight(.medium))
          .foregroundColor(DesignTokens.inkMuted)
        Spacer()
        if store.onlineDevices.isEmpty && pairedWebSessions.isEmpty {
          Text("暂无在线目标")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        } else {
          Picker(
            "",
            selection: Binding<String>(
              get: {
                if let ws = selectedWebSessionId { return "web:\(ws)" }
                return selectedDevice?.deviceId ?? ""
              },
              set: { val in
                if val.hasPrefix("web:") {
                  selectedWebSessionId = String(val.dropFirst(4))
                  selectedTargetDeviceId = nil
                  selectedProtocol = .dazzdrop
                } else {
                  selectedWebSessionId = nil
                  selectedTargetDeviceId = val
                  if let dev = store.onlineDevices.first(where: { $0.deviceId == val }) {
                    selectedProtocol = dev.preferredProtocol
                  }
                }
              }
            )
          ) {
            ForEach(store.onlineDevices) { device in
              Text(device.displayName + (device.keyMismatch ? "（密钥异常）" : ""))
                .tag(device.deviceId)
            }
            ForEach(pairedWebSessions) { session in
              Text("网页访客：\(session.pairedGuestLabel ?? session.pairingCode)")
                .tag("web:\(session.sessionId)")
            }
          }
          .labelsHidden()
          .frame(maxWidth: 220)
        }
      }

      if selectedWebSessionId == nil, let device = selectedDevice {
        let sendable = store.sendableProtocols(for: device)
        HStack {
          Text("发送协议")
            .font(.caption.weight(.medium))
            .foregroundColor(DesignTokens.inkMuted)
          Spacer()
          if sendable.count > 1 {
            Picker(
              "",
              selection: Binding(
                get: { selectedProtocol },
                set: { nextProto in
                  selectedProtocol = nextProto
                  if store.activeDraft != nil {
                    Task { await store.setDraftTargetProtocol(nextProto) }
                  }
                }
              )
            ) {
              ForEach(sendable, id: \.self) { proto in
                Text(proto.displayName + (proto == device.preferredProtocol ? "（推荐）" : ""))
                  .tag(proto)
              }
            }
            .labelsHidden()
            .frame(maxWidth: 220)
          } else {
            ProtocolBadgeView(proto: selectedProtocol, highlighted: true)
          }
        }
      }
    }
  }

  @ViewBuilder
  private var precheckBanner: some View {
    if !draftItems.isEmpty && !capabilityPrecheck.isAllowed {
      VStack(alignment: .leading, spacing: 6) {
        HStack(spacing: 6) {
          Image(systemName: "exclamationmark.triangle.fill")
            .font(.caption)
            .foregroundColor(DesignTokens.statusWarning)
          Text(capabilityPrecheck.reason ?? "所选协议不支持当前暂存内容。")
            .font(.caption)
            .foregroundColor(DesignTokens.inkPrimary)
        }
        if !capabilityPrecheck.suggestedProtocols.isEmpty {
          HStack(spacing: 6) {
            Text("改用：")
              .font(.caption2)
              .foregroundColor(DesignTokens.inkMuted)
            ForEach(capabilityPrecheck.suggestedProtocols, id: \.self) { alt in
              Button(alt.displayName) {
                selectedProtocol = alt
                Task { await store.setDraftTargetProtocol(alt) }
              }
              .controlSize(.mini)
              .buttonStyle(.bordered)
            }
          }
        }
      }
      .padding(10)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(DesignTokens.statusWarningTint, in: RoundedRectangle(cornerRadius: 8))
    }
  }

  private var footerActions: some View {
    let hasItems = (store.activeDraft?.itemCount ?? 0) > 0
    let targetBlocked =
      selectedDevice?.keyMismatch == true || selectedDevice?.trustLevel == .blocked
    let canSend =
      hasItems && !isSubmitting && capabilityPrecheck.isAllowed
      && (selectedWebSessionId != nil || (selectedDevice != nil && !targetBlocked))

    return HStack(spacing: 8) {
      Button("清空") {
        Task { await store.clearDraft() }
      }
      .disabled(!hasItems || isSubmitting)

      Button("通过网页分享") {
        Task { await store.shareActiveDraftToWeb() }
      }
      .disabled(!hasItems || isSubmitting || store.settings?.allowWebSessions == false)

      Spacer()

      Button(isSubmitting ? "发送中..." : "发送") {
        isSubmitting = true
        Task {
          if let wsId = selectedWebSessionId,
            let session = pairedWebSessions.first(where: { $0.sessionId == wsId })
          {
            _ = await store.submitActiveDraft(toWebSession: session)
          } else if let device = selectedDevice {
            _ = await store.submitActiveDraft(toDevice: device, proto: selectedProtocol)
          }
          isSubmitting = false
        }
      }
      .buttonStyle(.borderedProminent)
      .tint(DesignTokens.brandPrimary)
      .disabled(!canSend)
    }
  }

  private var textInputSheet: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text("添加文本或链接至投放架")
        .font(.headline)
      TextEditor(text: $textInput)
        .frame(height: 110)
        .padding(4)
        .overlay(
          RoundedRectangle(cornerRadius: 8)
            .stroke(DesignTokens.borderSubtle, lineWidth: 1)
        )
      HStack {
        Spacer()
        Button("取消") { showTextSheet = false }
        Button("添加") {
          let trimmed = textInput.trimmingCharacters(in: .whitespacesAndNewlines)
          guard !trimmed.isEmpty else { return }
          let item: DraftItemInput
          if let url = URL(string: trimmed),
            let scheme = url.scheme?.lowercased(),
            scheme == "http" || scheme == "https",
            url.host != nil
          {
            item = DraftItemInput.link(trimmed)
          } else {
            item = DraftItemInput.text(textInput)
          }
          showTextSheet = false
          Task { await store.stageItemsInDraft([item]) }
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .disabled(textInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
    }
    .padding(18)
    .frame(width: 340)
  }

  private func syncTargetDefaults() {
    if selectedTargetDeviceId == nil, let first = store.onlineDevices.first {
      selectedTargetDeviceId = first.deviceId
      selectedProtocol = store.activeDraft?.targetProtocol ?? first.preferredProtocol
    }
  }
}
