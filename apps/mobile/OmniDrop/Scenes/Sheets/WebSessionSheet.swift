import SwiftUI

struct WebSessionSheet: View {
  @ObservedObject var store: MobileRuntimeStore
  @Environment(\.dismiss) private var dismiss

  @State private var selectedMode: WebSessionMode = .bidirectional
  @State private var includeStagedItems = true
  @State private var isCreating = false

  private var liveSession: WebSessionDTO? {
    store.webSessions.first(where: { $0.state.isLive })
  }

  var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          if let session = liveSession {
            activeSessionView(session)
          } else {
            createSessionView
          }
        }
        .padding(16)
      }
      .background(MobileTheme.pageBackground)
      .navigationTitle("免安装网页会话")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("关闭") { dismiss() }
        }
      }
    }
  }

  private var createSessionView: some View {
    VStack(alignment: .leading, spacing: 16) {
      VStack(alignment: .leading, spacing: 8) {
        HStack(spacing: 8) {
          MobileBadge(
            text: "仅限 OmniDrop 协议",
            systemImage: ProtocolKind.omnidrop.systemImage,
            foreground: .white,
            background: MobileTheme.primary
          )
        }
        Text("免安装网页会话可让对方通过任意浏览器与本机安全收发文件，访客仅在本次会话内有效。")
          .font(.footnote)
          .foregroundStyle(.secondary)
      }
      .padding(16)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(
        MobileTheme.cardBackground,
        in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
      )

      if store.settings?.allowWebSessions == false {
        VStack(alignment: .leading, spacing: 10) {
          Label("网页会话功能已在设置中停用", systemImage: "exclamationmark.triangle.fill")
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(MobileTheme.warning)
          Button("前往设置开启") {
            dismiss()
            store.selectedTab = .settings
          }
          .font(.subheadline.weight(.semibold))
          .foregroundStyle(MobileTheme.primaryDeep)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
          MobileTheme.warningTint,
          in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
        )
      }

      VStack(alignment: .leading, spacing: 12) {
        Text("传输方向")
          .font(.subheadline.weight(.semibold))

        Picker("传输方向", selection: $selectedMode) {
          ForEach(WebSessionMode.allCases) { mode in
            Text(mode.displayName).tag(mode)
          }
        }
        .pickerStyle(.segmented)

        if !store.stagedItems.isEmpty && selectedMode != .receiveFromWeb {
          Toggle(isOn: $includeStagedItems) {
            Text("附带当前待发的 \(store.stagedItems.count) 项内容")
              .font(.subheadline)
          }
          .tint(MobileTheme.primary)
        }

        Button {
          Task {
            isCreating = true
            let itemsToAttach: [DraftItemInput]? =
              (includeStagedItems && selectedMode != .receiveFromWeb && !store.stagedItems.isEmpty)
              ? store.stagedItems
              : nil
            _ = await store.createWebSession(mode: selectedMode, presetItems: itemsToAttach)
            isCreating = false
          }
        } label: {
          if isCreating {
            ProgressView()
              .frame(maxWidth: .infinity)
              .padding(.vertical, 6)
          } else {
            Text("开启网页会话")
              .font(.headline)
              .frame(maxWidth: .infinity)
              .padding(.vertical, 6)
          }
        }
        .buttonStyle(.borderedProminent)
        .tint(MobileTheme.primary)
        .disabled(isCreating || store.settings?.allowWebSessions == false)
      }
      .padding(16)
      .background(
        MobileTheme.cardBackground,
        in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
      )
    }
  }

  private func activeSessionView(_ session: WebSessionDTO) -> some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(spacing: 8) {
        MobileBadge(
          text: session.channel.displayName,
          systemImage: session.channel.systemImage,
          foreground: MobileTheme.primaryDeep,
          background: MobileTheme.tint
        )
        MobileBadge(
          text: session.state.displayName,
          foreground: .white,
          background: session.state == .paired ? MobileTheme.primary : MobileTheme.primaryDeep
        )
        Spacer()
        TimelineView(.periodic(from: .now, by: 1)) { context in
          Text(MobileFormatters.countdownString(until: session.expiresAt, now: context.date))
            .font(.caption.monospacedDigit())
            .foregroundStyle(.secondary)
        }
      }

      if let pendingPeer = store.pendingWebPeers[session.sessionId] {
        VStack(alignment: .leading, spacing: 10) {
          Label("有浏览器访客请求加入", systemImage: "person.badge.clock.fill")
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(MobileTheme.primaryDeep)
          Text(pendingPeer.pairedGuestLabel ?? "浏览器访客")
            .font(.headline)
          if let hint = pendingPeer.remoteHint, !hint.isEmpty {
            Text("来源：\(hint)")
              .font(.caption)
              .foregroundStyle(.secondary)
          }
          HStack(spacing: 12) {
            Button("拒绝") {
              Task {
                await store.rejectWebPeer(
                  sessionId: session.sessionId,
                  pendingPeerId: pendingPeer.pendingPeerId
                )
              }
            }
            .buttonStyle(.bordered)
            .frame(maxWidth: .infinity)

            Button("批准连接") {
              Task {
                await store.approveWebPeer(
                  sessionId: session.sessionId,
                  pendingPeerId: pendingPeer.pendingPeerId
                )
              }
            }
            .buttonStyle(.borderedProminent)
            .tint(MobileTheme.primary)
            .frame(maxWidth: .infinity)
          }
        }
        .padding(14)
        .background(
          MobileTheme.tint,
          in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
        )
      }

      VStack(spacing: 12) {
        if let qrImage = PlatformQRCode.makeImage(from: session.qrPayload) {
          qrImage
            .interpolation(.none)
            .resizable()
            .scaledToFit()
            .frame(width: 200, height: 200)
            .padding(12)
            .background(Color.white, in: RoundedRectangle(cornerRadius: 16))
        }

        VStack(spacing: 4) {
          Text("会话短码")
            .font(.caption)
            .foregroundStyle(.secondary)
          Text(session.pairingCode)
            .font(.system(size: 24, weight: .bold, design: .monospaced))
            .tracking(4)
        }

        Text(session.accessUrl)
          .font(.caption.monospaced())
          .foregroundStyle(.secondary)
          .multilineTextAlignment(.center)
          .lineLimit(2)

        HStack(spacing: 12) {
          Button {
            PlatformClipboard.copy(session.accessUrl)
            store.showToast(title: "已复制访问链接")
          } label: {
            Label("复制链接", systemImage: "doc.on.doc")
              .frame(maxWidth: .infinity)
          }
          .buttonStyle(.bordered)

          Button {
            PlatformSystemActions.shareText(session.accessUrl)
          } label: {
            Label("分享链接", systemImage: "square.and.arrow.up")
              .frame(maxWidth: .infinity)
          }
          .buttonStyle(.bordered)
        }
      }
      .frame(maxWidth: .infinity)
      .padding(16)
      .background(
        MobileTheme.cardBackground,
        in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
      )

      if session.state == .paired {
        VStack(alignment: .leading, spacing: 6) {
          Label(
            "已连接：\(session.pairedGuestLabel ?? "浏览器临时访客")",
            systemImage: "globe"
          )
          .font(.subheadline.weight(.semibold))
          Text("临时网页访客仅在本次会话内有效，不会被添加到长期信任列表。")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
          MobileTheme.cardBackground,
          in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
        )
      }

      Label("网页会话进行期间请保持应用在前台，屏幕将自动保持常亮。", systemImage: "sun.max")
        .font(.caption)
        .foregroundStyle(.secondary)

      Button(role: .destructive) {
        Task {
          await store.closeWebSession(sessionId: session.sessionId)
          dismiss()
        }
      } label: {
        Text("结束会话")
          .font(.headline)
          .frame(maxWidth: .infinity)
          .padding(.vertical, 8)
      }
      .buttonStyle(.bordered)
    }
  }
}
