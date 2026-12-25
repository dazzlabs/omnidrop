import SwiftUI

/// Language, color mode, and four-theme appearance selector with live transfer card preview.
public struct AppearanceSettingsView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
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
        // Live Transfer Card Preview
        MobileConcentricCard {
          VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
              Circle()
                .fill(palette.fill)
                .frame(width: 40, height: 40)
                .overlay {
                  MobileIcon(.laptop, size: 18)
                    .foregroundColor(palette.fg)
                }

              VStack(alignment: .leading, spacing: 2) {
                Text("MacBook Pro")
                  .font(.subheadline.weight(.semibold))
                  .foregroundColor(palette.fg)
                Text(LocaleKeys.appearance.preview.subtitle.tr())
                  .font(.caption)
                  .foregroundColor(palette.fgMuted)
              }
              Spacer()
              MobileProtocolBadge(.dazzdrop)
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
              Text(LocaleKeys.appearance.preview.status.tr(appState.themeFamily.title))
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

        // App Display Language
        VStack(alignment: .leading, spacing: 8) {
          MobileSectionHeader(LocaleKeys.appearance.section.language.tr())

          MobileConcentricCard {
            Menu {
              ForEach(AppLocale.supportedLanguages) { lang in
                Button {
                  appState.appLocale = lang.code
                } label: {
                  HStack {
                    Text(lang.nativeName)
                    if appLocale.languageCode == lang.code {
                      MobileSymbol.checkmark.image
                    }
                  }
                }
              }
            } label: {
              HStack(spacing: 12) {
                MobileSettingsIconBadge(
                  icon: .globe,
                  background: Color.rgbHex(0x2563EB)
                )
                Text(LocaleKeys.appearance.section.language.tr())
                  .font(.subheadline.weight(.medium))
                  .foregroundColor(palette.fg)
                Spacer()
                Text(appLocale.displayName(for: appLocale.languageCode))
                  .font(.subheadline)
                  .foregroundColor(palette.fgMuted)
                MobileIcon(.chevronDown, size: 13)
                  .foregroundColor(palette.fgFaint)
              }
              .padding(.horizontal, 16)
              .padding(.vertical, 13)
              .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("mobile.settings.appearance.language")
          }
        }

        // Light / Dark / System Mode
        VStack(alignment: .leading, spacing: 8) {
          MobileSectionHeader(LocaleKeys.appearance.section.mode.tr())

          MobileConcentricCard {
            Picker(LocaleKeys.appearance.section.mode.tr(), selection: $appState.themeMode) {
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
          MobileSectionHeader(LocaleKeys.appearance.section.theme.tr())

          LazyVGrid(columns: columns, spacing: 10) {
            ForEach(ThemeFamily.allCases) { family in
              themeTile(family: family)
            }
          }

          Text(LocaleKeys.appearance.themeFooter.tr())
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
    .navigationTitle(LocaleKeys.appearance.title.tr())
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
