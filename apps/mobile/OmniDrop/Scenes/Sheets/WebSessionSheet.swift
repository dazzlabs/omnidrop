import SwiftUI

/// Clientless Web Guest session host sheet (QR code + 6-digit code + guest approval, locked to OmniDrop).
public struct WebSessionSheet: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  public init() {}

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(spacing: 16) {
          if let session = appState.activeWebSession {
            activeSessionView(session)
          } else {
            emptyStartView
          }
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle("免安装网页分享")
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton {
            appState.showingWebSessionSheet = false
            dismiss()
          }
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private func activeSessionView(_ session: MockWebSession) -> some View {
    VStack(spacing: 16) {
      MobileConcentricCard {
        VStack(spacing: 16) {
          HStack {
            MobileProtocolBadge(.omnidrop)
            MobileStatusPill(
              session.channel.displayName,
              icon: .wifi,
              foreground: palette.fgSecondary,
              background: palette.fill
            )
            Spacer()
            MobileStatusPill(
              session.state.displayName,
              foreground: session.state == .paired ? palette.successFg : palette.accentText,
              background: session.state == .paired ? palette.successSurface : palette.accentSurface
            )
          }

          if let qr = PlatformQRCode.makeImage(from: session.qrPayload) {
            qr
              .interpolation(.none)
              .resizable()
              .scaledToFit()
              .frame(width: 184, height: 184)
              .padding(12)
              .background(Color.white, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
          } else {
            RoundedRectangle(cornerRadius: 16, style: .continuous)
              .fill(palette.fill)
              .frame(width: 184, height: 184)
              .overlay {
                MobileIcon(.qrCode, size: 54)
                  .foregroundColor(palette.fg)
              }
          }

          VStack(spacing: 4) {
            Text(session.pairingCode)
              .font(.title2.weight(.bold).monospacedDigit())
              .tracking(3)
              .foregroundColor(palette.fg)

            Text(session.accessUrl)
              .font(.caption.monospaced())
              .foregroundColor(palette.fgMuted)
              .lineLimit(1)

            Text(
              session.mode == .receiveFromWeb
                ? "用手机或电脑浏览器扫码即可向本机上传文件"
                : "用浏览器扫码即可直接下载已选的 \(max(1, session.presetItemCount)) 项内容"
            )
            .font(.caption)
            .foregroundColor(palette.fgSecondary)
            .multilineTextAlignment(.center)
            .padding(.top, 2)
          }

          HStack(spacing: 10) {
            Button {
              PlatformClipboard.copy(session.accessUrl)
              appState.showToast("已复制网页访问链接", icon: .copy)
            } label: {
              Label("复制链接", systemImage: "doc.on.doc")
                .font(.footnote.weight(.semibold))
                .frame(maxWidth: .infinity)
            }
            .mobileGlassButtonStyle(prominent: false)

            Button {
              PlatformSystemActions.shareText(session.accessUrl)
            } label: {
              Label("分享链接", systemImage: "square.and.arrow.up")
                .font(.footnote.weight(.semibold))
                .frame(maxWidth: .infinity)
            }
            .mobileGlassButtonStyle(prominent: false)
          }
        }
        .padding(18)
      }

      if let pendingGuest = session.pendingGuestLabel {
        MobileConcentricCard(backgroundColor: palette.warnSurface) {
          VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
              MobileIcon(.globe, size: 18)
                .foregroundColor(palette.warnFg)
              Text("临时浏览器访客请求接入")
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
            }

            Text("访客：\(pendingGuest)（仅限本次会话有效，不会加入长期信任设备）")
              .font(.caption)
              .foregroundColor(palette.fgSecondary)

            HStack(spacing: 10) {
              Button {
                appState.rejectWebGuest()
              } label: {
                Text("拒绝")
                  .font(.footnote.weight(.semibold))
                  .foregroundColor(palette.fg)
                  .frame(maxWidth: .infinity, minHeight: 38)
                  .background(palette.cell, in: Capsule())
              }
              .buttonStyle(.plain)

              Button {
                appState.approveWebGuest()
              } label: {
                Text("批准接入")
                  .font(.footnote.weight(.semibold))
                  .foregroundColor(palette.onAccent)
                  .frame(maxWidth: .infinity, minHeight: 38)
                  .background(palette.accent, in: Capsule())
              }
              .buttonStyle(.plain)
            }
          }
          .padding(16)
        }
      } else if let connected = session.connectedGuestLabel {
        MobileConcentricCard(backgroundColor: palette.successSurface) {
          HStack(spacing: 10) {
            MobileIcon(.checkmarkCircleFilled, size: 20)
              .foregroundColor(palette.successFg)
            VStack(alignment: .leading, spacing: 2) {
              Text("已连接临时访客：\(connected)")
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
              Text("会话结束后二维码与一次性密钥将立即作废")
                .font(.caption)
                .foregroundColor(palette.fgMuted)
            }
            Spacer()
          }
          .padding(16)
        }
      } else {
        Button {
          appState.simulateWebGuestJoinRequest()
        } label: {
          Label("模拟浏览器访客扫码接入", systemImage: "sparkles")
            .font(.footnote.weight(.semibold))
            .foregroundColor(palette.accentText)
            .frame(maxWidth: .infinity, minHeight: 42)
            .background(palette.accentSurface, in: Capsule())
        }
        .buttonStyle(.plain)
      }

      Button(role: .destructive) {
        appState.closeWebSession()
        dismiss()
      } label: {
        Text("结束网页会话")
          .font(.body.weight(.semibold))
          .foregroundColor(palette.dangerFg)
          .frame(maxWidth: .infinity, minHeight: 46)
          .background(palette.dangerSurface, in: Capsule())
      }
      .buttonStyle(.plain)
    }
  }

  private var emptyStartView: some View {
    MobileConcentricCard {
      VStack(spacing: 14) {
        MobileIcon(.globe, size: 32)
          .foregroundColor(palette.accentText)
        Text("免安装网页分享")
          .font(.headline)
          .foregroundColor(palette.fg)
        Text("生成临时二维码与 6 位短码，对方无需安装客户端即可通过浏览器互传。")
          .font(.footnote)
          .foregroundColor(palette.fgMuted)
          .multilineTextAlignment(.center)

        Button {
          appState.startMockWebSession(mode: .bidirectional)
        } label: {
          Text("立即创建会话")
            .font(.body.weight(.semibold))
            .foregroundColor(palette.onAccent)
            .frame(maxWidth: .infinity, minHeight: 46)
            .background(palette.accent, in: Capsule())
        }
        .buttonStyle(.plain)
      }
      .padding(20)
    }
  }
}
