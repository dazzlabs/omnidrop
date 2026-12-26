import DazzUI
import SwiftUI

/// Explicit per-transfer protocol selection and capability precheck sheet shown before
/// sending staged draft items to a multi-protocol device or when a protocol precheck warns.
struct SendConfirmSheet: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme
  @Environment(\.dismiss) private var dismiss

  let device: Device

  @State private var chosenProtocol: ProtocolKind = .dazzdrop
  @State private var isSubmitting: Bool = false

  private var draftItems: [TransferItem] {
    store.activeDraft?.items ?? []
  }

  private var sendableProtocols: [ProtocolKind] {
    let available = store.sendableProtocols(for: device)
    return available.isEmpty ? device.supportedProtocols : available
  }

  private var precheck: CapabilityPrecheckResult {
    store.precheckCapability(
      itemKinds: draftItems.map(\.kind),
      maxItemBytes: draftItems.map(\.sizeBytes).max() ?? 0,
      proto: chosenProtocol,
      device: device
    )
  }

  var body: some View {
    let vars = theme.vars

    VStack(alignment: .leading, spacing: 16) {
      HStack(spacing: 12) {
        Circle()
          .fill(vars.colorPrimary[500].opacity(0.14))
          .frame(width: 42, height: 42)
          .overlay {
            Image(systemName: device.deviceKind.symbolName)
              .font(.system(size: 18, weight: .semibold))
              .foregroundStyle(vars.colorPrimary[600])
          }

        VStack(alignment: .leading, spacing: 2) {
          Text(LocaleKeys.send.confirm.title.tr(device.displayName))
            .font(.headline)
            .foregroundStyle(vars.colorContent)
          if let draft = store.activeDraft {
            Text(
              "\(LocaleKeys.common.itemsCount.tr(draft.itemCount)) · \(DazzDropFormatter.bytes(draft.totalBytes))"
            )
            .font(.caption)
            .foregroundStyle(vars.colorContentMuted)
          }
        }

        Spacer()

        SwiftUI.Button {
          dismiss()
        } label: {
          Image(systemName: "xmark")
            .font(.caption.weight(.semibold))
            .foregroundStyle(vars.colorContentMuted)
            .frame(width: 26, height: 26)
            .background(vars.colorSurfaceInset, in: Circle())
        }
        .buttonStyle(.plain)
      }

      VStack(alignment: .leading, spacing: 8) {
        Text(LocaleKeys.send.confirm.protocolLabel.tr())
          .font(.caption.weight(.semibold))
          .foregroundStyle(vars.colorContentMuted)

        HStack(spacing: 8) {
          ForEach(sendableProtocols, id: \.self) { proto in
            let isSelected = chosenProtocol == proto
            SwiftUI.Button {
              chosenProtocol = proto
            } label: {
              HStack(spacing: 5) {
                Text(proto.displayName)
                  .font(.caption.weight(.semibold))
                if proto == device.preferredProtocol {
                  Image(systemName: "star.fill")
                    .font(.system(size: 8))
                }
              }
              .foregroundStyle(isSelected ? vars.colorOnAccent : vars.colorContent)
              .padding(.horizontal, 12)
              .padding(.vertical, 7)
              .background(
                isSelected ? vars.colorPrimary[500] : vars.colorSurfaceInset,
                in: Capsule()
              )
            }
            .buttonStyle(.plain)
          }
        }
      }

      if !precheck.isAllowed {
        VStack(alignment: .leading, spacing: 6) {
          HStack(spacing: 6) {
            Image(systemName: "exclamationmark.triangle.fill")
              .foregroundStyle(vars.colorStatusWarning)
            Text(precheck.reason ?? LocaleKeys.shelf.precheckFallback.tr())
              .font(.caption)
              .foregroundStyle(vars.colorContent)
          }
          if !precheck.suggestedProtocols.isEmpty {
            HStack(spacing: 6) {
              Text(LocaleKeys.shelf.switchTo.tr())
                .font(.caption2)
                .foregroundStyle(vars.colorContentMuted)
              ForEach(precheck.suggestedProtocols, id: \.self) { alt in
                SwiftUI.Button(alt.displayName) {
                  chosenProtocol = alt
                }
                .controlSize(.mini)
              }
            }
          }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
          vars.colorStatusWarning.opacity(0.12),
          in: RoundedRectangle(cornerRadius: 12, style: .continuous)
        )
      }

      HStack(spacing: 10) {
        SwiftUI.Button {
          dismiss()
        } label: {
          Text(LocaleKeys.common.cancel.tr())
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(vars.colorContent)
            .frame(maxWidth: .infinity, minHeight: 38)
            .background(vars.colorSurfaceInset, in: Capsule())
        }
        .buttonStyle(.plain)

        SwiftUI.Button {
          isSubmitting = true
          Task {
            let ok = await store.submitActiveDraft(
              toDevice: device,
              proto: chosenProtocol
            )
            isSubmitting = false
            if ok {
              dismiss()
            }
          }
        } label: {
          Text(isSubmitting ? LocaleKeys.common.sending.tr() : LocaleKeys.send.confirm.sendNow.tr())
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(
              precheck.isAllowed && !isSubmitting ? vars.colorOnAccent : vars.colorContentMuted
            )
            .frame(maxWidth: .infinity, minHeight: 38)
            .background(
              precheck.isAllowed && !isSubmitting
                ? vars.colorPrimary[500] : vars.colorSurfaceInset,
              in: Capsule()
            )
        }
        .buttonStyle(.plain)
        .disabled(!precheck.isAllowed || isSubmitting || draftItems.isEmpty)
      }
    }
    .padding(20)
    .frame(width: 390)
    .background(vars.colorSurfaceRaised)
    .onAppear {
      chosenProtocol = store.activeDraft?.targetProtocol ?? device.preferredProtocol
    }
  }
}
