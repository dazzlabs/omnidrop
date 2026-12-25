import SwiftUI

/// Four-theme appearance selector with live OmniDrop transfer card preview.
public struct AppearanceSettingsView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.colorScheme) private var systemColorScheme

  private var resolvedAppearance: ColorScheme {
    appState.themeMode.colorScheme ?? systemColorScheme
  }

  private let columns = [
    GridItem(.flexible(), spacing: 10),
    GridItem(.flexible(), spacing: 10),
  ]

  public init() {}

  public var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        // Live OmniDrop Card Preview
        MobileConcentricCard {
          VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
              Circle()
                .fill(palette.fill)
                .frame(width: 40, height: 40)
                .overlay {
                  MobileIcon(.laptop, size: 18, weight: .semibold)
                    .foregroundColor(palette.fg)
                }

              VStack(alignment: .leading, spacing: 2) {
                Text("MacBook Pro")
                  .font(.subheadline.weight(.semibold))
                  .foregroundColor(palette.fg)
                Text("局域网直连 · 端到端加密")
                  .font(.caption)
                  .foregroundColor(palette.fgMuted)
              }
              Spacer()
              MobileProtocolBadge(.omnidrop)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 13)

            Rectangle()
              .fill(palette.highlightRule)
              .frame(height: MobileMetrics.highlightRuleHeight)

            HStack(spacing: 10) {
              Circle()
                .fill(palette.highlight)
                .frame(width: 7, height: 7)
              Text("正在传输 · 48.2 MB/s · \(appState.themeFamily.title)")
                .font(.caption.weight(.semibold))
                .foregroundColor(palette.accentText)
              Spacer()
              Text("76%")
                .font(.caption.weight(.bold).monospacedDigit())
                .foregroundColor(palette.fg)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 13)
            .background(palette.accentSurface)
          }
        }

        // Light / Dark / System Mode
        VStack(alignment: .leading, spacing: 8) {
          MobileSectionHeader("明暗模式")

          MobileConcentricCard {
            Picker("主题模式", selection: $appState.themeMode) {
              ForEach(ThemeMode.allCases) { mode in
                Text(mode.label).tag(mode)
              }
            }
            .pickerStyle(.segmented)
            .padding(12)
          }
        }

        // Four Theme Families
        VStack(alignment: .leading, spacing: 8) {
          MobileSectionHeader("主题风格")

          LazyVGrid(columns: columns, spacing: 10) {
            ForEach(ThemeFamily.allCases) { family in
              themeTile(family: family)
            }
          }

          Text("浅色与深色模式均可实时预览并自动保存。")
            .font(.footnote)
            .foregroundColor(palette.fgMuted)
            .padding(.horizontal, 6)
            .padding(.top, 2)
        }
      }
      .padding(.horizontal, MobileMetrics.horizontalInset)
      .padding(.top, 8)
      .padding(.bottom, 32)
    }
    .background(palette.grouped.ignoresSafeArea())
    .mobileScrollEdgeSoft()
    .navigationTitle("外观")
    .toolbarTitleDisplayMode(.inline)
  }

  private func themeTile(family: ThemeFamily) -> some View {
    let preview = family.palette(for: resolvedAppearance)
    let isSelected = appState.themeFamily == family

    return Button {
      withAnimation(.easeInOut(duration: 0.2)) {
        appState.themeFamily = family
      }
    } label: {
      VStack(alignment: .leading, spacing: 10) {
        HStack {
          ThemePaletteChip(family: family, colorScheme: resolvedAppearance)
          Spacer()
          if isSelected {
            MobileIcon(.checkmarkCircleFilled, size: 19)
              .foregroundColor(palette.accentText)
          } else {
            Circle()
              .fill(preview.highlight)
              .frame(width: 10, height: 10)
          }
        }

        VStack(alignment: .leading, spacing: 2) {
          Text(family.title)
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.fg)
          Text(family.description)
            .font(.caption2)
            .foregroundColor(palette.fgMuted)
            .lineLimit(2)
            .fixedSize(horizontal: false, vertical: true)
        }
      }
      .padding(14)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(isSelected ? palette.accentSurface : palette.cell)
      .clipShape(RoundedRectangle(cornerRadius: 20, style: .continuous))
      .overlay(
        RoundedRectangle(cornerRadius: 20, style: .continuous)
          .stroke(
            isSelected ? palette.accent : palette.separator,
            lineWidth: isSelected ? 1.5 : 0.5
          )
      )
    }
    .buttonStyle(.plain)
  }
}
