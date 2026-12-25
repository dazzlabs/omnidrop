import SwiftUI

/// Handles both outbound LocalSend receive-PIN entry and local LocalSend PIN configuration.
public struct PinPromptSheet: View {
  public enum Mode {
    case outboundTransfer(MockPinRetryContext)
    case configureLocalSend
  }

  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  public let mode: Mode

  @State private var pinInput = ""
  @State private var requirePinToggle = false

  public init(mode: Mode) {
    self.mode = mode
  }

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          switch mode {
          case .outboundTransfer(let context):
            outboundContent(context)
          case .configureLocalSend:
            configureContent
          }
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle(navigationTitle)
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton {
            if case .outboundTransfer = mode {
              appState.pendingPinRetry = nil
            }
            dismiss()
          }
        }
      }
      .onAppear {
        if case .configureLocalSend = mode,
          let localSend = appState.adapter(for: .localsend)
        {
          requirePinToggle = localSend.requirePin
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private var navigationTitle: String {
    switch mode {
    case .outboundTransfer: "输入接收验证码"
    case .configureLocalSend: "LocalSend 接收验证码"
    }
  }

  private func outboundContent(_ context: MockPinRetryContext) -> some View {
    VStack(alignment: .leading, spacing: 14) {
      MobileConcentricCard {
        VStack(alignment: .leading, spacing: 12) {
          HStack(spacing: 10) {
            MobileIcon(.lock, size: 19)
              .foregroundColor(palette.accentText)
            VStack(alignment: .leading, spacing: 2) {
              Text("\(context.peer.displayName) 已开启验证码保护")
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
              Text("请输入对方设备上显示的 LocalSend 接收验证码（Mock 演示码：\(context.peer.expectedPin ?? "2026")）")
                .font(.caption)
                .foregroundColor(palette.fgMuted)
            }
          }

          SecureField("输入验证码", text: $pinInput)
            .textFieldStyle(.roundedBorder)
            .mobileNoAutocapitalization()

          if let error = context.errorMessage {
            Text(error)
              .font(.caption)
              .foregroundColor(palette.dangerFg)
          }
        }
        .padding(16)
      }

      Button {
        let code = pinInput.trimmingCharacters(in: .whitespacesAndNewlines)
        pinInput = ""
        appState.startMockSend(
          to: context.peer,
          protocolKind: context.protocolKind,
          verificationPin: code
        )
      } label: {
        Text("提交并发送")
          .font(.body.weight(.semibold))
          .foregroundColor(
            pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
              ? palette.fgMuted : palette.onAccent
          )
          .frame(maxWidth: .infinity, minHeight: 48)
          .background(
            pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
              ? palette.fillStrong : palette.accent,
            in: Capsule()
          )
      }
      .buttonStyle(.plain)
      .disabled(pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }
  }

  private var configureContent: some View {
    let adapter = appState.adapter(for: .localsend)
    let needsInitialPin =
      requirePinToggle && !(adapter?.pinConfigured ?? false)
      && pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty

    return VStack(alignment: .leading, spacing: 14) {
      MobileConcentricCard {
        VStack(alignment: .leading, spacing: 14) {
          Toggle(isOn: $requirePinToggle) {
            VStack(alignment: .leading, spacing: 2) {
              Text("接收时需要验证码")
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
              Text(adapter?.pinConfigured == true ? "当前状态：已设置验证码" : "当前状态：未设置")
                .font(.caption)
                .foregroundColor(palette.fgMuted)
            }
          }
          .tint(palette.accent)

          if requirePinToggle {
            Divider()
            SecureField(
              adapter?.pinConfigured == true ? "输入新验证码（留空则沿用当前）" : "设置新的接收验证码",
              text: $pinInput
            )
            .textFieldStyle(.roundedBorder)
            .mobileNoAutocapitalization()

            Text("验证码仅保存于系统安全钥匙串，不会出现在日志或数据库中。")
              .font(.caption2)
              .foregroundColor(palette.fgMuted)
          }
        }
        .padding(16)
      }

      Button {
        appState.updateLocalSendPin(requirePin: requirePinToggle, newPin: pinInput)
        dismiss()
      } label: {
        Text("保存设置")
          .font(.body.weight(.semibold))
          .foregroundColor(needsInitialPin ? palette.fgMuted : palette.onAccent)
          .frame(maxWidth: .infinity, minHeight: 48)
          .background(needsInitialPin ? palette.fillStrong : palette.accent, in: Capsule())
      }
      .buttonStyle(.plain)
      .disabled(needsInitialPin)
    }
  }
}
