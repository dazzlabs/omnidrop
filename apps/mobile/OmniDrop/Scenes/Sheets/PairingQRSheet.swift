import SwiftUI

#if os(iOS) && canImport(AVFoundation)
  import AVFoundation
#endif

enum PairingSheetMode: String, CaseIterable, Identifiable {
  case invite = "invite"
  case join = "join"

  var id: String { rawValue }

  var title: String {
    switch self {
    case .invite: return "展示本机配对码"
    case .join: return "输入或扫码加入"
    }
  }
}

struct PairingQRSheet: View {
  @ObservedObject var store: MobileRuntimeStore
  @Environment(\.dismiss) private var dismiss

  @State private var mode: PairingSheetMode
  @State private var invitation: PairingInvitationResult?
  @State private var activeChallenge: PairingChallengeDTO?
  @State private var joinCodeInput = ""
  @State private var isLoading = false
  @State private var cameraPermissionDenied = false

  init(
    store: MobileRuntimeStore,
    initialMode: PairingSheetMode = .invite,
    initialChallenge: PairingChallengeDTO? = nil
  ) {
    self.store = store
    self._mode = State(initialValue: initialMode)
    self._activeChallenge = State(initialValue: initialChallenge)
  }

  var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          if let challenge = activeChallenge ?? store.incomingPairingChallenge {
            sasVerificationView(challenge: challenge)
          } else {
            Picker("配对方式", selection: $mode) {
              ForEach(PairingSheetMode.allCases) { item in
                Text(item.title).tag(item)
              }
            }
            .pickerStyle(.segmented)

            Text("配对与长期信任仅适用于 OmniDrop 协议设备，完成后可进行端到端身份钉扎。")
              .font(.footnote)
              .foregroundStyle(.secondary)

            if mode == .invite {
              inviteSection
            } else {
              joinSection
            }
          }
        }
        .padding(16)
      }
      .background(MobileTheme.pageBackground)
      .navigationTitle("OmniDrop 设备配对")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("关闭") {
            if let challenge = activeChallenge ?? store.incomingPairingChallenge {
              Task { await store.rejectPairing(pairingId: challenge.pairingId) }
            }
            dismiss()
          }
        }
      }
      .task {
        if activeChallenge == nil && store.incomingPairingChallenge == nil && mode == .invite {
          await loadInvitation()
        }
      }
      .onChange(of: mode) { _, newMode in
        if newMode == .invite && invitation == nil {
          Task { await loadInvitation() }
        }
      }
    }
  }

  private var inviteSection: some View {
    VStack(spacing: 16) {
      if isLoading && invitation == nil {
        ProgressView("正在生成配对邀请...")
          .frame(maxWidth: .infinity)
          .padding(.vertical, 36)
      } else if let invitation {
        VStack(spacing: 14) {
          if let qrImage = PlatformQRCode.makeImage(from: invitation.qrPayload) {
            qrImage
              .interpolation(.none)
              .resizable()
              .scaledToFit()
              .frame(width: 210, height: 210)
              .padding(14)
              .background(Color.white, in: RoundedRectangle(cornerRadius: 16))
          } else {
            VStack(spacing: 8) {
              Image(systemName: "qrcode")
                .font(.system(size: 56))
                .foregroundStyle(MobileTheme.primary)
              Text("请将下方短配对码输入到对方设备")
                .font(.caption)
                .foregroundStyle(.secondary)
            }
            .frame(width: 210, height: 140)
            .background(MobileTheme.tint, in: RoundedRectangle(cornerRadius: 16))
          }

          VStack(spacing: 4) {
            Text("一次性配对码")
              .font(.caption)
              .foregroundStyle(.secondary)
            Text(invitation.pairingCode)
              .font(.system(size: 24, weight: .bold, design: .monospaced))
              .tracking(4)
              .foregroundStyle(MobileTheme.ink)
          }

          TimelineView(.periodic(from: .now, by: 1)) { context in
            let remaining = MobileFormatters.countdownString(
              until: invitation.expiresAt,
              now: context.date
            )
            Label("有效期剩余：\(remaining)", systemImage: "clock")
              .font(.caption)
              .foregroundStyle(.secondary)
          }

          HStack(spacing: 12) {
            Button {
              PlatformClipboard.copy(invitation.pairingCode)
              store.showToast(title: "已复制配对码")
            } label: {
              Label("复制配对码", systemImage: "doc.on.doc")
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.bordered)

            Button {
              Task { await loadInvitation() }
            } label: {
              Label("重新生成", systemImage: "arrow.clockwise")
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .tint(MobileTheme.primary)
          }
        }
        .frame(maxWidth: .infinity)
        .padding(16)
        .background(
          MobileTheme.cardBackground,
          in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
        )
      } else {
        Button("生成配对邀请") {
          Task { await loadInvitation() }
        }
        .buttonStyle(.borderedProminent)
        .tint(MobileTheme.primary)
        .frame(maxWidth: .infinity)
      }
    }
  }

  private var joinSection: some View {
    VStack(alignment: .leading, spacing: 14) {
      if cameraPermissionDenied {
        VStack(alignment: .leading, spacing: 8) {
          Label("未获得相机权限，已切换为手动输入模式", systemImage: "camera.fill")
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(MobileTheme.warning)
          Button("前往系统设置开启相机") {
            PlatformSystemActions.openSystemSettings()
          }
          .font(.footnote.weight(.semibold))
          .foregroundStyle(MobileTheme.primaryDeep)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
          MobileTheme.warningTint,
          in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
        )
      }

      VStack(alignment: .leading, spacing: 10) {
        Text("输入对方配对码或二维码内容")
          .font(.subheadline.weight(.semibold))

        TextField("例如：ABCD-1234 或 omnidrop://pair?...", text: $joinCodeInput)
          .textInputAutocapitalization(.never)
          .autocorrectionDisabled(true)
          .padding(12)
          .background(
            MobileTheme.pageBackground,
            in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
          )

        HStack(spacing: 10) {
          Button {
            if let clip = PlatformClipboard.paste(), !clip.isEmpty {
              joinCodeInput = clip
            } else {
              store.showToast(title: "剪贴板为空")
            }
          } label: {
            Label("粘贴", systemImage: "doc.on.clipboard")
          }
          .buttonStyle(.bordered)

          #if os(iOS) && canImport(AVFoundation)
            Button {
              checkCameraAvailability()
            } label: {
              Label("检查相机扫码", systemImage: "qrcode.viewfinder")
            }
            .buttonStyle(.bordered)
          #endif
        }

        Button {
          Task { await submitJoin() }
        } label: {
          if isLoading {
            ProgressView()
              .frame(maxWidth: .infinity)
              .padding(.vertical, 6)
          } else {
            Text("发起安全配对")
              .font(.headline)
              .frame(maxWidth: .infinity)
              .padding(.vertical, 6)
          }
        }
        .buttonStyle(.borderedProminent)
        .tint(MobileTheme.primary)
        .disabled(
          isLoading || joinCodeInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
      .padding(16)
      .background(
        MobileTheme.cardBackground,
        in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
      )
    }
  }

  private func sasVerificationView(challenge: PairingChallengeDTO) -> some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(spacing: 12) {
        Image(systemName: challenge.resolvedDeviceKind.systemImage)
          .font(.title2)
          .foregroundStyle(MobileTheme.primaryDeep)
          .frame(width: 44, height: 44)
          .background(MobileTheme.tint, in: RoundedRectangle(cornerRadius: 12))

        VStack(alignment: .leading, spacing: 4) {
          Text(challenge.resolvedDisplayName)
            .font(.headline)
          Text("请与对方设备核对以下 6 位安全验证码是否完全一致")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
      }

      VStack(spacing: 6) {
        Text("安全验证码")
          .font(.caption)
          .foregroundStyle(.secondary)
        Text(challenge.sasCode)
          .font(.system(size: 32, weight: .bold, design: .monospaced))
          .tracking(6)
          .foregroundStyle(MobileTheme.ink)
      }
      .frame(maxWidth: .infinity)
      .padding(.vertical, 16)
      .background(
        MobileTheme.tint,
        in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
      )

      VStack(alignment: .leading, spacing: 4) {
        Text("对方身份指纹")
          .font(.caption)
          .foregroundStyle(.secondary)
        Text(challenge.keyFingerprint)
          .font(.caption.monospaced())
          .textSelection(.enabled)
      }
      .padding(12)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(
        MobileTheme.pageBackground,
        in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
      )

      HStack(spacing: 12) {
        Button {
          Task {
            isLoading = true
            await store.rejectPairing(pairingId: challenge.pairingId)
            activeChallenge = nil
            isLoading = false
            dismiss()
          }
        } label: {
          Text("不一致并取消")
            .font(.headline)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 8)
        }
        .buttonStyle(.bordered)
        .disabled(isLoading)

        Button {
          Task {
            isLoading = true
            let ok = await store.confirmPairing(
              pairingId: challenge.pairingId,
              expectedFingerprint: challenge.keyFingerprint
            )
            isLoading = false
            if ok {
              activeChallenge = nil
              dismiss()
            }
          }
        } label: {
          Text("确认一致并信任")
            .font(.headline)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 8)
        }
        .buttonStyle(.borderedProminent)
        .tint(MobileTheme.primary)
        .disabled(isLoading)
      }
    }
    .padding(16)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
  }

  private func loadInvitation() async {
    isLoading = true
    invitation = await store.createPairingInvitation()
    isLoading = false
  }

  private func submitJoin() async {
    let trimmed = joinCodeInput.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    isLoading = true
    let isQR = trimmed.lowercased().hasPrefix("omnidrop://") || trimmed.contains("{")
    let challenge = await store.joinPairing(
      qrPayload: isQR ? trimmed : nil,
      pairingCode: isQR ? nil : trimmed,
      peerDeviceId: nil
    )
    isLoading = false
    if let challenge {
      activeChallenge = challenge
    }
  }

  #if os(iOS) && canImport(AVFoundation)
    private func checkCameraAvailability() {
      let status = AVCaptureDevice.authorizationStatus(for: .video)
      switch status {
      case .denied, .restricted:
        cameraPermissionDenied = true
      case .notDetermined:
        AVCaptureDevice.requestAccess(for: .video) { granted in
          DispatchQueue.main.async {
            if !granted {
              cameraPermissionDenied = true
            } else {
              store.showToast(title: "相机权限已就绪", message: "可将扫描得到的配对码或链接粘贴到输入框中。")
            }
          }
        }
      case .authorized:
        cameraPermissionDenied = false
        store.showToast(title: "请使用手动配对码或粘贴链接", message: "在真机扫码场景中可直接填入扫描结果。")
      @unknown default:
        break
      }
    }
  #endif
}
