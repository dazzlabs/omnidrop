import DazzUI
import SwiftUI

/// Dedicated Visibility & Receive Access sub-page pushed from the Receive identity card,
/// mirroring Mobile's `VisibilitySettingsView`.
struct VisibilitySettingsView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme

  @State private var displayNameInput: String = ""
  @State private var maxAutoAcceptMBInput: String = ""

  var body: some View {
    let vars = theme.vars

    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        // Device display name
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(LocaleKeys.receive.section.deviceName.tr())
          DesktopConcentricCard {
            HStack(spacing: 10) {
              TextField(LocaleKeys.settings.identity.namePlaceholder.tr(), text: $displayNameInput)
                .textFieldStyle(.roundedBorder)
                .onSubmit { saveDisplayName() }

              SwiftUI.Button(LocaleKeys.common.save.tr()) {
                saveDisplayName()
              }
              .buttonStyle(.borderedProminent)
              .tint(vars.colorPrimary[500])
              .controlSize(.small)
              .disabled(
                displayNameInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                  || displayNameInput.trimmingCharacters(in: .whitespacesAndNewlines)
                    == store.identity?.displayName
              )
            }
            .padding(16)
          }
        }

        // Nearby Discovery Toggle
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(LocaleKeys.receive.allowDiscovery.tr())
          DesktopConcentricCard {
            HStack {
              VStack(alignment: .leading, spacing: 3) {
                Text(LocaleKeys.receive.allowDiscovery.tr())
                  .font(.body.weight(.medium))
                  .foregroundStyle(vars.colorContent)
                Text(LocaleKeys.settings.network.discoverable.tr())
                  .font(.caption)
                  .foregroundStyle(vars.colorContentMuted)
              }
              Spacer(minLength: 12)
              Toggle(
                "",
                isOn: Binding(
                  get: { store.settings?.discoverable ?? true },
                  set: { next in Task { await store.toggleDiscoverable(next) } }
                )
              )
              .labelsHidden()
              .toggleStyle(.switch)
              .tint(vars.colorPrimary[500])
            }
            .padding(16)
          }
        }

        // Inbound Receive Policy
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(LocaleKeys.receive.inboundPolicy.tr())
          DesktopConcentricCard {
            VStack(spacing: 0) {
              ForEach(Array(AutoAcceptPolicy.allCases.enumerated()), id: \.element.id) {
                index, policy in
                if index > 0 {
                  Rectangle()
                    .fill(vars.colorBorderMuted)
                    .frame(height: vars.strokeHairline)
                    .padding(.leading, 16)
                }

                let isSelected = (store.settings?.autoAcceptPolicy ?? .alwaysAsk) == policy
                SwiftUI.Button {
                  var patch = SettingsUpdatePatch()
                  patch.autoAcceptPolicy = policy
                  Task { _ = await store.updateSettings(patch) }
                } label: {
                  HStack(spacing: 12) {
                    Image(systemName: isSelected ? "checkmark.circle.fill" : "circle")
                      .font(.system(size: 18))
                      .foregroundStyle(isSelected ? vars.colorPrimary[500] : vars.colorContentFaint)

                    Text(policy.displayName)
                      .font(.subheadline.weight(isSelected ? .semibold : .regular))
                      .foregroundStyle(vars.colorContent)

                    Spacer()
                  }
                  .padding(.horizontal, 16)
                  .padding(.vertical, 13)
                  .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
              }

              if store.settings?.autoAcceptPolicy == .trustedOnly {
                Rectangle()
                  .fill(vars.colorBorderMuted)
                  .frame(height: vars.strokeHairline)
                HStack(spacing: 10) {
                  Text(LocaleKeys.settings.receive.autoAcceptLimit.tr())
                    .font(.caption)
                    .foregroundStyle(vars.colorContentMuted)
                  TextField(
                    LocaleKeys.settings.receive.limitPlaceholder.tr(),
                    text: $maxAutoAcceptMBInput
                  )
                  .textFieldStyle(.roundedBorder)
                  .frame(width: 140)
                  SwiftUI.Button(LocaleKeys.common.save.tr()) {
                    var patch = SettingsUpdatePatch()
                    let trimmed = maxAutoAcceptMBInput.trimmingCharacters(in: .whitespaces)
                    if trimmed.isEmpty {
                      patch.maxAutoAcceptBytes = .clear
                    } else if let mb = UInt64(trimmed), mb > 0 {
                      patch.maxAutoAcceptBytes = .set(mb * 1_048_576)
                    }
                    Task { _ = await store.updateSettings(patch) }
                  }
                  .controlSize(.small)
                  Spacer()
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
              }
            }
          }

          Text(LocaleKeys.settings.receive.thirdPartyNote.tr())
            .font(.caption)
            .foregroundStyle(vars.colorContentMuted)
            .padding(.horizontal, 4)
        }

        // Save Folder Quick Card
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(LocaleKeys.receive.defaultFolder.tr())
          DesktopConcentricCard {
            HStack(spacing: 12) {
              Image(systemName: "folder.fill")
                .font(.system(size: 16))
                .foregroundStyle(vars.colorPrimary[500])

              Text(
                ((store.settings?.receiveDirectory
                  ?? DesktopPlatformServices.defaultReceiveDirectory()) as NSString)
                  .abbreviatingWithTildeInPath
              )
              .font(.subheadline)
              .foregroundStyle(vars.colorContent)
              .lineLimit(1)
              .truncationMode(.middle)

              Spacer()

              SwiftUI.Button(LocaleKeys.receive.changeFolder.tr()) {
                if let picked = DesktopPlatformServices.pickReceiveDirectory(
                  initialPath: store.settings?.receiveDirectory
                ) {
                  var patch = SettingsUpdatePatch()
                  patch.receiveDirectory = picked
                  Task { _ = await store.updateSettings(patch) }
                }
              }
              .controlSize(.small)
            }
            .padding(16)
          }
        }
      }
      .padding(.horizontal, DesktopLayout.horizontalInset)
      .padding(.top, 6)
      .padding(.bottom, 28)
      .frame(maxWidth: DesktopLayout.maxStageWidth, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .onAppear { syncInputs() }
    .onChange(of: store.identity?.displayName) { _ in syncInputs() }
    .onChange(of: store.settings?.updatedAt) { _ in syncInputs() }
  }

  private func syncInputs() {
    if let name = store.identity?.displayName {
      displayNameInput = name
    }
    if let maxBytes = store.settings?.maxAutoAcceptBytes {
      maxAutoAcceptMBInput = "\(max(1, maxBytes / 1_048_576))"
    } else {
      maxAutoAcceptMBInput = ""
    }
  }

  private func saveDisplayName() {
    let trimmed = displayNameInput.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    Task { await store.updateDisplayName(trimmed) }
  }
}
