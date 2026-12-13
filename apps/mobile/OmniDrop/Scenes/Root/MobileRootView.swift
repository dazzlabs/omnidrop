import SwiftUI

private enum MobileRootModal: Identifiable {
  case keyMismatch(KeyMismatchAlertData)
  case incomingOffer(IncomingOfferPayload)
  case pinRetry(PendingPinRetryContext)
  case incomingPairing(PairingChallengeDTO)

  var id: String {
    switch self {
    case .keyMismatch(let alert):
      return "keyMismatch:\(alert.id)"
    case .incomingOffer(let offer):
      return "incomingOffer:\(offer.id)"
    case .pinRetry(let ctx):
      return "pinRetry:\(ctx.id.uuidString)"
    case .incomingPairing(let challenge):
      return "incomingPairing:\(challenge.id)"
    }
  }
}

struct MobileRootView: View {
  @ObservedObject var store: MobileRuntimeStore

  var body: some View {
    ZStack(alignment: .top) {
      if store.isStarting {
        startupLoadingView
      } else if let error = store.startupError {
        startupErrorView(error)
      } else {
        mainTabView
      }

      if let notice = store.activeNotice {
        toastBanner(notice)
          .transition(.move(edge: .top).combined(with: .opacity))
          .zIndex(100)
      }
    }
    .animation(.easeInOut(duration: 0.2), value: store.activeNotice)
    .sheet(item: activeModalBinding) { modal in
      switch modal {
      case .keyMismatch(let alert):
        KeyMismatchAlertSheet(store: store, alert: alert)
      case .incomingOffer(let offer):
        IncomingOfferSheet(store: store, offer: offer)
      case .pinRetry(let context):
        PinPromptSheet(store: store, mode: .outboundTransfer(context))
      case .incomingPairing(let challenge):
        PairingQRSheet(store: store, initialMode: .join, initialChallenge: challenge)
      }
    }
  }

  private var activeModalBinding: Binding<MobileRootModal?> {
    Binding(
      get: {
        // Strict priority order: KeyMismatch > IncomingOffer > PinRetry > IncomingPairing.
        if let alert = store.activeKeyMismatch {
          return .keyMismatch(alert)
        }
        if let offer = store.activeIncomingOffer {
          return .incomingOffer(offer)
        }
        if let pinRetry = store.pendingPinRetry {
          return .pinRetry(pinRetry)
        }
        if let pairing = store.incomingPairingChallenge {
          return .incomingPairing(pairing)
        }
        return nil
      },
      set: { newValue in
        guard newValue == nil else { return }
        if store.activeKeyMismatch != nil {
          // Non-dismissible; only explicit button clears `activeKeyMismatch`.
          return
        }
        if let current = store.activeIncomingOffer {
          Task { await store.rejectIncomingOffer(current) }
        } else if store.pendingPinRetry != nil {
          store.pendingPinRetry = nil
        } else if let challenge = store.incomingPairingChallenge {
          Task { await store.rejectPairing(pairingId: challenge.pairingId) }
        }
      }
    )
  }

  private var mainTabView: some View {
    TabView(selection: $store.selectedTab) {
      NearbySendView(store: store)
        .tabItem {
          Label("附近与发送", systemImage: "dot.radiowaves.left.and.right")
        }
        .tag(MobileTab.nearby)

      ActivityHistoryView(store: store)
        .tabItem {
          Label("传输与历史", systemImage: "arrow.up.arrow.down.circle")
        }
        .badge(store.activeInFlightCount)
        .tag(MobileTab.activity)

      TrustDevicesView(store: store)
        .tabItem {
          Label("设备与信任", systemImage: "checkmark.shield")
        }
        .tag(MobileTab.trust)

      MobileSettingsView(store: store)
        .tabItem {
          Label("设置", systemImage: "gearshape")
        }
        .tag(MobileTab.settings)
    }
    .tint(MobileTheme.primary)
  }

  private var startupLoadingView: some View {
    VStack(spacing: 16) {
      Spacer()
      Image(systemName: "bolt.shield.fill")
        .font(.system(size: 48))
        .foregroundStyle(MobileTheme.primary)
      Text("OmniDrop")
        .font(.title.bold())
      ProgressView("正在启动本地加密运行时...")
        .tint(MobileTheme.primary)
      Spacer()
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background(MobileTheme.pageBackground)
  }

  private func startupErrorView(_ error: MobileUserError) -> some View {
    VStack(spacing: 16) {
      Spacer()
      Image(systemName: "exclamationmark.triangle.fill")
        .font(.system(size: 44))
        .foregroundStyle(MobileTheme.danger)
      Text(error.title)
        .font(.headline)
      Text(error.message)
        .font(.subheadline)
        .foregroundStyle(.secondary)
        .multilineTextAlignment(.center)
        .padding(.horizontal, 32)

      Button {
        Task { await store.retryStartup() }
      } label: {
        Text("重试启动")
          .font(.headline)
          .padding(.horizontal, 24)
          .padding(.vertical, 10)
      }
      .buttonStyle(.borderedProminent)
      .tint(MobileTheme.primary)

      DisclosureGroup("技术详情") {
        Text("\(error.technicalCode): \(error.technicalDetail)")
          .font(.caption2.monospaced())
          .foregroundStyle(.secondary)
          .frame(maxWidth: .infinity, alignment: .leading)
      }
      .padding(.horizontal, 32)
      .padding(.top, 8)
      Spacer()
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background(MobileTheme.pageBackground)
  }

  private func toastBanner(_ notice: MobileToastNotice) -> some View {
    HStack(alignment: .top, spacing: 10) {
      Image(systemName: notice.isError ? "exclamationmark.circle.fill" : "checkmark.circle.fill")
        .foregroundStyle(notice.isError ? MobileTheme.danger : MobileTheme.primary)
        .padding(.top, 2)

      VStack(alignment: .leading, spacing: 4) {
        Text(notice.title)
          .font(.subheadline.weight(.semibold))
          .foregroundStyle(.primary)
        if let message = notice.message, !message.isEmpty {
          Text(message)
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        if notice.recoveryAction != .none, let btnTitle = notice.recoveryTitle {
          Button(btnTitle) {
            store.performRecoveryAction(notice.recoveryAction)
          }
          .font(.caption.weight(.semibold))
          .foregroundStyle(MobileTheme.primaryDeep)
          .padding(.top, 2)
        }
      }

      Spacer(minLength: 4)

      Button {
        store.activeNotice = nil
      } label: {
        Image(systemName: "xmark")
          .font(.caption.weight(.bold))
          .foregroundStyle(.secondary)
      }
      .buttonStyle(.plain)
    }
    .padding(14)
    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 14))
    .overlay(
      RoundedRectangle(cornerRadius: 14)
        .strokeBorder(
          notice.isError ? MobileTheme.danger.opacity(0.35) : MobileTheme.primary.opacity(0.35),
          lineWidth: 1
        )
    )
    .shadow(color: Color.black.opacity(0.08), radius: 8, y: 4)
    .padding(.horizontal, 16)
    .padding(.top, 8)
  }
}
