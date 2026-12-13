import Combine
import SwiftUI

/// OmniDrop-only clientless browser WebSession modal: create, display QR/code,
/// approve/reject pending browser guest, view paired session, and close.
struct WebSessionModalView: View {
  @ObservedObject var store: RuntimeStore
  @Environment(\.dismiss) private var dismiss

  @State private var selectedMode: WebSessionMode = .bidirectional
  @State private var limitTransfers: Bool = false
  @State private var maxTransfersCount: Int = 5
  @State private var isWorking: Bool = false
  @State private var copiedUrl: Bool = false
  @State private var now: Date = Date()

  private let timer = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

  private var currentSession: WebSession? {
    if let focused = store.focusedWebSessionId,
      let match = store.activeWebSessions.first(where: { $0.sessionId == focused })
    {
      return match
    }
    return store.activeWebSessions.first
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack {
        VStack(alignment: .leading, spacing: 2) {
          Text("免安装网页会话")
            .font(.title3.weight(.semibold))
            .foregroundColor(DesignTokens.inkPrimary)
          Text("仅运行于 OmniDrop 端到端加密通道，对方浏览器无需安装应用")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        Spacer()
        Button("关闭窗口") {
          store.showWebSessionModal = false
          dismiss()
        }
      }

      if let session = currentSession {
        activeSessionBody(session: session)
      } else {
        createSessionBody
      }
    }
    .padding(22)
    .frame(width: 430)
    .onReceive(timer) { tick in
      now = tick
    }
  }

  private var createSessionBody: some View {
    VStack(alignment: .leading, spacing: 14) {
      if store.settings?.allowWebSessions == false {
        VStack(alignment: .leading, spacing: 8) {
          Text("网页会话总开关已关闭")
            .font(.subheadline.weight(.semibold))
            .foregroundColor(DesignTokens.statusWarning)
          Text("请在“设置 → 发现与网络”中开启网页会话后再创建链接。")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          Button("前往设置开启") {
            store.showWebSessionModal = false
            store.navigateToSettings(section: "network")
            dismiss()
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DesignTokens.statusWarningTint, in: RoundedRectangle(cornerRadius: 10))
      } else {
        VStack(alignment: .leading, spacing: 6) {
          Text("数据流向模式")
            .font(.caption.weight(.medium))
            .foregroundColor(DesignTokens.inkMuted)
          Picker("", selection: $selectedMode) {
            ForEach(WebSessionMode.allCases) { mode in
              Text(mode.displayName).tag(mode)
            }
          }
          .pickerStyle(.segmented)
          .labelsHidden()
        }

        Toggle("限制本次会话最大传输次数", isOn: $limitTransfers)
          .font(.subheadline)
        if limitTransfers {
          Stepper("最多允许 \(maxTransfersCount) 次传输", value: $maxTransfersCount, in: 1...50)
            .font(.caption)
        }

        HStack {
          Spacer()
          Button(isWorking ? "正在创建..." : "创建网页会话") {
            isWorking = true
            Task {
              await store.createWebSession(
                mode: selectedMode,
                maxTransfers: limitTransfers ? UInt32(maxTransfersCount) : nil
              )
              isWorking = false
            }
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
          .disabled(isWorking)
        }
      }
    }
  }

  private func activeSessionBody(session: WebSession) -> some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack {
        StatusPillView(
          text: session.state.displayName,
          color: session.state == .paired ? DesignTokens.statusSuccess : DesignTokens.brandPrimary
        )
        Label(session.channel.displayName, systemImage: session.channel.symbolName)
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Spacer()
        Text("剩余 \(OmniDropFormatter.countdown(until: session.expiresAt, now: now))")
          .font(.caption.monospacedDigit())
          .foregroundColor(DesignTokens.inkMuted)
      }

      if session.state == .active {
        VStack(spacing: 12) {
          QRCodeImageView(payload: session.qrPayload, size: 168)

          VStack(spacing: 4) {
            Text("接入短码")
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
            Text(session.pairingCode)
              .font(.system(size: 24, weight: .bold, design: .monospaced))
              .tracking(4)
              .foregroundColor(DesignTokens.brandAccent)
          }

          HStack(spacing: 8) {
            Text(session.accessUrl)
              .font(.caption.monospaced())
              .lineLimit(1)
              .truncationMode(.middle)
              .foregroundColor(DesignTokens.inkPrimary)
            Spacer()
            Button(copiedUrl ? "已复制" : "复制链接") {
              DesktopPlatformServices.copyToClipboard(session.accessUrl)
              copiedUrl = true
              DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                copiedUrl = false
              }
            }
            .controlSize(.small)
          }
          .padding(8)
          .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
        }
        .frame(maxWidth: .infinity)

        if let pending = store.pendingWebPeers[session.sessionId] {
          VStack(alignment: .leading, spacing: 8) {
            Text("有浏览器访客请求接入")
              .font(.subheadline.weight(.semibold))
              .foregroundColor(DesignTokens.inkPrimary)
            Text(
              [pending.pairedGuestLabel, pending.remoteHint].compactMap { $0 }
                .joined(separator: " · ")
            )
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
            HStack(spacing: 10) {
              Button("拒绝") {
                Task {
                  await store.rejectWebPeer(
                    sessionId: session.sessionId,
                    pendingPeerId: pending.pendingPeerId
                  )
                }
              }
              .frame(maxWidth: .infinity)
              Button("允许接入") {
                Task {
                  await store.approveWebPeer(
                    sessionId: session.sessionId,
                    pendingPeerId: pending.pendingPeerId
                  )
                }
              }
              .buttonStyle(.borderedProminent)
              .tint(DesignTokens.brandPrimary)
              .frame(maxWidth: .infinity)
            }
          }
          .padding(12)
          .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 10))
        }
      } else if session.state == .paired {
        VStack(alignment: .leading, spacing: 8) {
          Label("已绑定单个浏览器访客，邀请码已失效", systemImage: "lock.fill")
            .font(.subheadline.weight(.medium))
            .foregroundColor(DesignTokens.brandAccent)
          if let label = session.pairedGuestLabel {
            Text("访客信息：\(label)")
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
          }
          Text("浏览器上传的文件始终需要您手动确认后才会保存。")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 10))
      }

      HStack {
        Spacer()
        Button("结束会话", role: .destructive) {
          Task {
            await store.closeWebSession(sessionId: session.sessionId)
            store.showWebSessionModal = false
            dismiss()
          }
        }
      }
    }
  }
}
