import Combine
import SwiftUI

/// Clientless browser WebSession management view (`网页`, strictly `omnidrop`-only).
struct WebSessionView: View {
  @ObservedObject var store: RuntimeStore
  @State private var sessionToClose: WebSession? = nil
  @State private var now: Date = Date()

  private let timer = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        headerBanner

        if store.activeWebSessions.isEmpty {
          emptyStateCard
        } else {
          VStack(spacing: 12) {
            ForEach(store.activeWebSessions) { session in
              sessionCard(session)
            }
          }
        }
      }
      .padding(20)
      .frame(maxWidth: 870, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .background(DesignTokens.surfaceStage)
    .onReceive(timer) { tick in
      now = tick
    }
    .alert(
      "结束网页会话？",
      isPresented: Binding(
        get: { sessionToClose != nil },
        set: { if !$0 { sessionToClose = nil } }
      )
    ) {
      Button("取消", role: .cancel) { sessionToClose = nil }
      Button("结束会话", role: .destructive) {
        if let target = sessionToClose {
          Task { await store.closeWebSession(sessionId: target.sessionId) }
        }
        sessionToClose = nil
      }
    } message: {
      Text("结束会话后，原网页链接与二维码将立即失效，会话内正在进行的传输也会中止。")
    }
  }

  private var headerBanner: some View {
    HStack(spacing: 14) {
      ZStack {
        RoundedRectangle(cornerRadius: 12)
          .fill(DesignTokens.brandTint)
          .frame(width: 44, height: 44)
        Image(systemName: "globe")
          .font(.system(size: 20, weight: .semibold))
          .foregroundColor(DesignTokens.brandPrimary)
      }
      VStack(alignment: .leading, spacing: 3) {
        Text("免安装网页会话")
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Text("仅通过 OmniDrop 端到端加密协议运行。生成临时二维码或链接，对方在浏览器中即可与本机互传文件。")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }
      Spacer()
      Button("新建网页会话") {
        store.focusedWebSessionId = nil
        store.showWebSessionModal = true
      }
      .buttonStyle(.borderedProminent)
      .tint(DesignTokens.brandPrimary)
      .disabled(store.settings?.allowWebSessions == false)
    }
    .padding(16)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }

  private var emptyStateCard: some View {
    VStack(spacing: 12) {
      Image(systemName: "qrcode.viewfinder")
        .font(.system(size: 34))
        .foregroundColor(DesignTokens.brandPrimary.opacity(0.7))
      Text("当前没有活跃的网页会话")
        .font(.subheadline.weight(.semibold))
        .foregroundColor(DesignTokens.inkPrimary)
      if store.settings?.allowWebSessions == false {
        Text("网页会话总开关已在设置中关闭。")
          .font(.caption)
          .foregroundColor(DesignTokens.statusWarning)
        Button("前往设置开启") {
          store.navigateToSettings(section: "network")
        }
        .controlSize(.small)
      } else {
        Text("适合向未安装 OmniDrop 的手机或电脑临时收发文件，访客连接需经您手动批准。")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Button("立即创建网页会话") {
          store.focusedWebSessionId = nil
          store.showWebSessionModal = true
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
      }
    }
    .frame(maxWidth: .infinity)
    .padding(.vertical, 42)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }

  private func sessionCard(_ session: WebSession) -> some View {
    let pending = store.pendingWebPeers[session.sessionId]

    return VStack(alignment: .leading, spacing: 10) {
      HStack {
        StatusPillView(
          text: session.state.displayName,
          color: session.state == .paired ? DesignTokens.statusSuccess : DesignTokens.brandPrimary
        )
        Text(session.mode.displayName)
          .font(.caption.weight(.medium))
          .foregroundColor(DesignTokens.inkPrimary)
        Label(session.channel.displayName, systemImage: session.channel.symbolName)
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Spacer()
        Text("剩余 \(OmniDropFormatter.countdown(until: session.expiresAt, now: now))")
          .font(.caption.monospacedDigit())
          .foregroundColor(DesignTokens.inkMuted)
      }

      if session.state == .active {
        HStack {
          Text("短码：\(session.pairingCode)")
            .font(.subheadline.monospaced().weight(.semibold))
            .foregroundColor(DesignTokens.brandAccent)
          Spacer()
          Button("复制链接") {
            DesktopPlatformServices.copyToClipboard(session.accessUrl)
          }
          .controlSize(.small)
          Button("查看二维码") {
            store.focusedWebSessionId = session.sessionId
            store.showWebSessionModal = true
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
          .controlSize(.small)
        }
      } else if let label = session.pairedGuestLabel {
        Text("已连接访客：\(label)")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }

      if let pending {
        HStack {
          Text("待审批访客：\(pending.pairedGuestLabel)")
            .font(.caption.weight(.semibold))
            .foregroundColor(DesignTokens.brandAccent)
          Spacer()
          Button("拒绝") {
            Task {
              await store.rejectWebPeer(
                sessionId: session.sessionId,
                pendingPeerId: pending.pendingPeerId
              )
            }
          }
          .controlSize(.small)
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
          .controlSize(.small)
        }
        .padding(10)
        .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 8))
      }

      HStack {
        Spacer()
        Button("结束会话", role: .destructive) {
          sessionToClose = session
        }
        .controlSize(.small)
      }
    }
    .padding(14)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }
}
