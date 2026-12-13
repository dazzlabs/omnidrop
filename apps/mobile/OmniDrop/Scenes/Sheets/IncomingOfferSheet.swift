import SwiftUI

struct IncomingOfferSheet: View {
  @ObservedObject var store: MobileRuntimeStore
  let offer: IncomingOfferPayload

  @State private var selectedConflictPolicy: ConflictPolicy
  @State private var verificationCodeConfirmed = false
  @State private var showBlockConfirmation = false
  @State private var isSubmitting = false

  init(store: MobileRuntimeStore, offer: IncomingOfferPayload) {
    self.store = store
    self.offer = offer
    self._selectedConflictPolicy = State(
      initialValue: store.settings?.conflictPolicy ?? .autoRename
    )
  }

  private var requiresCodeConfirmation: Bool {
    offer.effectiveVerificationCode != nil
  }

  private var canAccept: Bool {
    !isSubmitting && (!requiresCodeConfirmation || verificationCodeConfirmed)
  }

  private var canQuickBlock: Bool {
    offer.protocolKind == .omnidrop && offer.peerDevice.deviceKind != .webGuest
  }

  var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          headerCard

          if offer.protocolKind.isThirdParty {
            HStack(spacing: 10) {
              Image(systemName: "hand.raised.fill")
                .foregroundStyle(MobileTheme.warning)
              Text("通过外部互通协议发来，需手动确认后才会保存。")
                .font(.footnote)
                .foregroundStyle(.primary)
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
              MobileTheme.warningTint,
              in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
            )
          }

          if let code = offer.effectiveVerificationCode {
            verificationCodeCard(code: code)
          }

          itemsSummaryCard

          conflictPolicyCard

          secondaryActionSection
        }
        .padding(16)
      }
      .background(MobileTheme.pageBackground)
      .navigationTitle("收到传输请求")
      .navigationBarTitleDisplayMode(.inline)
      .safeAreaInset(edge: .bottom) {
        actionBar
      }
      .alert("确定屏蔽此设备？", isPresented: $showBlockConfirmation) {
        Button("取消", role: .cancel) {}
        Button("屏蔽并拒绝", role: .destructive) {
          Task {
            isSubmitting = true
            _ = await store.setTrustLevel(
              deviceId: offer.peerDevice.deviceId,
              level: .blocked,
              displayName: offer.peerDevice.displayName,
              deviceKind: offer.peerDevice.deviceKind
            )
            isSubmitting = false
          }
        }
      } message: {
        Text("将立即中断与 \(offer.peerDevice.displayName) 进行中的传输，并静默拒收其后续请求。")
      }
    }
  }

  private var headerCard: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack(alignment: .top, spacing: 12) {
        Image(systemName: offer.peerDevice.deviceKind.systemImage)
          .font(.title2)
          .foregroundStyle(MobileTheme.primaryDeep)
          .frame(width: 44, height: 44)
          .background(MobileTheme.tint, in: RoundedRectangle(cornerRadius: 12))

        VStack(alignment: .leading, spacing: 4) {
          Text(offer.peerDevice.displayName)
            .font(.headline)
          Text(offer.peerDevice.deviceKind.displayName)
            .font(.caption)
            .foregroundStyle(.secondary)
        }

        Spacer()

        TimelineView(.periodic(from: .now, by: 1)) { context in
          MobileBadge(
            text: MobileFormatters.countdownString(until: offer.expiresAt, now: context.date),
            systemImage: "clock",
            foreground: MobileTheme.primaryDeep,
            background: MobileTheme.tint
          )
        }
      }

      HStack(spacing: 8) {
        MobileBadge(
          text: offer.protocolKind.displayName,
          systemImage: offer.protocolKind.systemImage,
          foreground: offer.protocolKind.isNative ? .white : MobileTheme.ink,
          background: offer.protocolKind.isNative ? MobileTheme.primary : MobileTheme.softSurface
        )

        MobileBadge(
          text: offer.channel.displayName,
          systemImage: offer.channel.systemImage,
          foreground: MobileTheme.primaryDeep,
          background: MobileTheme.tint
        )

        if offer.protocolKind == .omnidrop {
          MobileBadge(
            text: offer.peerDevice.trustLevel.displayName,
            systemImage: offer.peerDevice.trustLevel == .trusted
              ? "checkmark.shield.fill" : "shield",
            foreground: offer.peerDevice.trustLevel == .trusted
              ? MobileTheme.primaryDeep : MobileTheme.muted,
            background: offer.peerDevice.trustLevel == .trusted
              ? MobileTheme.tint : MobileTheme.softSurface
          )
        }
      }
    }
    .padding(16)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
  }

  private func verificationCodeCard(code: String) -> some View {
    VStack(alignment: .leading, spacing: 12) {
      Text("请核对设备屏幕上的短核验码")
        .font(.subheadline.weight(.semibold))

      Text(code)
        .font(.system(size: 26, weight: .bold, design: .monospaced))
        .tracking(5)
        .frame(maxWidth: .infinity)
        .padding(.vertical, 12)
        .background(
          MobileTheme.tint,
          in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
        )
        .foregroundStyle(MobileTheme.ink)

      Toggle(isOn: $verificationCodeConfirmed) {
        Text("我已确认核验码与发送方屏幕一致")
          .font(.subheadline)
      }
      .tint(MobileTheme.primary)
    }
    .padding(16)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
  }

  private var itemsSummaryCard: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Text("待接收内容")
          .font(.subheadline.weight(.semibold))
        Spacer()
        Text(
          "\(offer.transfer.itemCount) 项 · \(MobileFormatters.byteCount(offer.transfer.totalBytes))"
        )
        .font(.caption)
        .foregroundStyle(.secondary)
      }

      if let items = offer.transfer.items, !items.isEmpty {
        ForEach(items.prefix(5)) { item in
          HStack(spacing: 10) {
            Image(systemName: item.kind.systemImage)
              .foregroundStyle(MobileTheme.primary)
              .frame(width: 22)
            VStack(alignment: .leading, spacing: 2) {
              Text(item.name)
                .font(.subheadline)
                .lineLimit(1)
              if let text = item.inlineText, !text.isEmpty {
                Text(text)
                  .font(.caption)
                  .foregroundStyle(.secondary)
                  .lineLimit(2)
              }
            }
            Spacer()
            Text(MobileFormatters.byteCount(item.sizeBytes))
              .font(.caption)
              .foregroundStyle(.secondary)
          }
        }
        if items.count > 5 {
          Text("以及另外 \(items.count - 5) 项内容")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
      }
    }
    .padding(16)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
  }

  private var conflictPolicyCard: some View {
    VStack(alignment: .leading, spacing: 8) {
      Text("同名文件处理")
        .font(.subheadline.weight(.semibold))
      Picker("同名文件处理", selection: $selectedConflictPolicy) {
        ForEach(ConflictPolicy.allCases) { policy in
          Text(policy.displayName).tag(policy)
        }
      }
      .pickerStyle(.segmented)
    }
    .padding(16)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
  }

  private var secondaryActionSection: some View {
    Group {
      if canQuickBlock {
        Button(role: .destructive) {
          showBlockConfirmation = true
        } label: {
          Label("屏蔽此设备并拒绝", systemImage: "hand.raised.slash")
            .font(.subheadline)
            .frame(maxWidth: .infinity)
        }
        .padding(.vertical, 6)
      } else if offer.protocolKind.isThirdParty {
        Button {
          Task {
            await store.rejectIncomingOffer(offer)
            store.selectedTab = .settings
          }
        } label: {
          Label("拒绝并前往设置停用 \(offer.protocolKind.displayName)", systemImage: "gearshape")
            .font(.subheadline)
            .frame(maxWidth: .infinity)
        }
        .foregroundStyle(MobileTheme.primaryDeep)
        .padding(.vertical, 6)
      }
    }
  }

  private var actionBar: some View {
    HStack(spacing: 12) {
      Button {
        Task {
          isSubmitting = true
          await store.rejectIncomingOffer(offer)
          isSubmitting = false
        }
      } label: {
        Text("拒绝")
          .font(.headline)
          .frame(maxWidth: .infinity)
          .padding(.vertical, 12)
      }
      .buttonStyle(.bordered)
      .disabled(isSubmitting)

      Button {
        Task {
          isSubmitting = true
          await store.acceptIncomingOffer(
            offer,
            conflictPolicy: selectedConflictPolicy,
            verificationCodeConfirmed: verificationCodeConfirmed
          )
          isSubmitting = false
        }
      } label: {
        Text(requiresCodeConfirmation ? "核验码一致并接收" : "接收")
          .font(.headline)
          .frame(maxWidth: .infinity)
          .padding(.vertical, 12)
      }
      .buttonStyle(.borderedProminent)
      .tint(MobileTheme.primary)
      .disabled(!canAccept)
    }
    .padding(16)
    .background(.ultraThinMaterial)
  }
}
