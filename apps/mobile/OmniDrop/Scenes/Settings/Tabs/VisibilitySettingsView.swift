import SwiftUI

/// Modeled directly on Pixel 10 Quick Share's "谁能与您分享内容" screen,
/// paired with OmniDrop's canonical AutoAcceptPolicy controls.
public struct VisibilitySettingsView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  public init() {}

  public var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        // Master visibility pill toggle card (matching Pixel 10 top pill switch)
        MobileConcentricCard(
          backgroundColor: appState.discoverable ? palette.accentSurface : palette.fill
        ) {
          Toggle(isOn: $appState.discoverable) {
            Text("对附近的设备可见")
              .font(.body.weight(.semibold))
              .foregroundColor(palette.fg)
          }
          .tint(palette.accent)
          .padding(.horizontal, 18)
          .padding(.vertical, 16)
        }

        Text("您需要将设备设为可见，其他人才能在后台发现并与您共享内容；停留在「接收」页面时也会自动暂时对附近可见。")
          .font(.footnote)
          .foregroundColor(palette.fgMuted)
          .padding(.horizontal, 6)

        // Visibility Scope Radio Group
        MobileConcentricCard {
          VStack(spacing: 0) {
            ForEach(Array(VisibilityScope.allCases.enumerated()), id: \.element) { idx, scope in
              visibilityOptionRow(scope)
              if idx < VisibilityScope.allCases.count - 1 {
                Divider().padding(.leading, 54)
              }
            }
          }
        }
        .opacity(appState.discoverable ? 1.0 : 0.48)
        .disabled(!appState.discoverable)

        // Receive Confirmation Policy (`AutoAcceptPolicy`)
        VStack(alignment: .leading, spacing: 8) {
          MobileSectionHeader("入站接收策略")

          MobileConcentricCard {
            VStack(spacing: 0) {
              ForEach(Array(AutoAcceptPolicy.allCases.enumerated()), id: \.element) { idx, policy in
                policyOptionRow(policy)
                if idx < AutoAcceptPolicy.allCases.count - 1 {
                  Divider().padding(.leading, 54)
                }
              }
            }
          }

          Text(appState.autoAcceptPolicy.descriptionText)
            .font(.footnote)
            .foregroundColor(palette.fgMuted)
            .padding(.horizontal, 6)
        }
      }
      .padding(.horizontal, MobileMetrics.horizontalInset)
      .padding(.top, 10)
      .padding(.bottom, 32)
    }
    .background(palette.grouped.ignoresSafeArea())
    .mobileScrollEdgeSoft()
    .navigationTitle("谁能与您分享内容")
    .toolbarTitleDisplayMode(.inline)
  }

  private func visibilityOptionRow(_ scope: VisibilityScope) -> some View {
    let isSelected = appState.visibilityScope == scope
    return Button {
      appState.visibilityScope = scope
    } label: {
      HStack(spacing: 14) {
        MobileIcon(isSelected ? .checkmarkCircleFilled : .circle, size: 22)
          .foregroundColor(isSelected ? palette.accentText : palette.fgFaint)

        VStack(alignment: .leading, spacing: 3) {
          Text(scope.title)
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.fg)
          Text(scope.subtitle)
            .font(.caption)
            .foregroundColor(palette.fgMuted)
            .fixedSize(horizontal: false, vertical: true)
        }

        Spacer(minLength: 4)
      }
      .padding(.horizontal, 16)
      .padding(.vertical, 14)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
  }

  private func policyOptionRow(_ policy: AutoAcceptPolicy) -> some View {
    let isSelected = appState.autoAcceptPolicy == policy
    return Button {
      appState.autoAcceptPolicy = policy
    } label: {
      HStack(spacing: 14) {
        MobileIcon(isSelected ? .checkmarkCircleFilled : .circle, size: 22)
          .foregroundColor(isSelected ? palette.accentText : palette.fgFaint)

        VStack(alignment: .leading, spacing: 3) {
          Text(policy.displayName)
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.fg)
        }

        Spacer(minLength: 4)
      }
      .padding(.horizontal, 16)
      .padding(.vertical, 14)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
  }
}
