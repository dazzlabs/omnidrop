import DazzUI
import SwiftUI

/// Menu Bar / System Tray popover (`tray`): local device status, discoverable toggle,
/// protocol summary, quick actions, active transfers with cancel, and open/quit actions.
struct TrayPopoverView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme
  let onOpenMainWindow: () -> Void
  let onOpenDropShelf: () -> Void
  let onRequestQuit: () -> Void

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      headerSection
      discoverableRow
      protocolSummaryRow
      Divider()
      quickActionsGrid
      if !store.inFlightTransfers.isEmpty {
        Divider()
        activeTransfersSection
      }
      Divider()
      footerRow
    }
    .padding(14)
    .frame(width: DesignTokens.trayPopoverWidth)
    .background(theme.vars.colorSurfaceGrouped)
  }

  private var headerSection: some View {
    HStack(spacing: 10) {
      ZStack {
        Circle()
          .fill(DesignTokens.brandTint)
          .frame(width: 32, height: 32)
        Image(systemName: "arrow.up.arrow.down")
          .font(.system(size: 13, weight: .bold))
          .foregroundColor(DesignTokens.brandPrimary)
      }
      VStack(alignment: .leading, spacing: 2) {
        Text(store.identity?.displayName ?? LocaleKeys.app.name.tr())
          .font(.subheadline.weight(.semibold))
          .foregroundColor(DesignTokens.inkPrimary)
          .lineLimit(1)
        HStack(spacing: 5) {
          Circle()
            .fill(statusDotColor)
            .frame(width: 6, height: 6)
          Text(
            LocaleKeys.tray.onlineSummary.tr(store.runtimeModeSummary, store.onlineDevices.count)
          )
          .font(.caption2)
          .foregroundColor(DesignTokens.inkMuted)
        }
      }
      Spacer()
    }
  }

  private var statusDotColor: Color {
    if store.keyMismatchAlert != nil { return DesignTokens.statusDanger }
    if store.hasDegradedEnabledAdapter { return DesignTokens.statusWarning }
    if store.phase == .connected { return DesignTokens.statusSuccess }
    return DesignTokens.inkMuted
  }

  private var discoverableRow: some View {
    HStack {
      Text(LocaleKeys.tray.allowDiscovery.tr())
        .font(.subheadline)
        .foregroundColor(DesignTokens.inkPrimary)
      Spacer()
      Toggle(
        "",
        isOn: Binding(
          get: { store.settings?.discoverable ?? true },
          set: { next in
            Task { await store.toggleDiscoverable(next) }
          }
        )
      )
      .labelsHidden()
      .toggleStyle(.switch)
      .tint(DesignTokens.brandPrimary)
    }
  }

  private var protocolSummaryRow: some View {
    Button {
      store.navigateToSettings(section: "protocols")
      onOpenMainWindow()
    } label: {
      HStack(spacing: 6) {
        Image(
          systemName: store.hasDegradedEnabledAdapter
            ? "exclamationmark.triangle.fill" : "checkmark.circle.fill"
        )
        .font(.caption)
        .foregroundColor(
          store.hasDegradedEnabledAdapter ? DesignTokens.statusWarning : DesignTokens.brandPrimary
        )
        Text(LocaleKeys.status.protocolsEnabled.tr(store.enabledAdaptersCount))
          .font(.caption.weight(.medium))
          .foregroundColor(DesignTokens.inkPrimary)
        if store.hasDegradedEnabledAdapter {
          Text(LocaleKeys.adapter.status.degraded.tr())
            .font(.caption2)
            .foregroundColor(DesignTokens.statusWarning)
        }
        Spacer()
        Image(systemName: "chevron.right")
          .font(.caption2)
          .foregroundColor(DesignTokens.inkMuted)
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 7)
      .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
    }
    .buttonStyle(.plain)
  }

  private var quickActionsGrid: some View {
    LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible())], spacing: 8) {
      trayActionButton(
        title: store.activeDraft != nil
          ? LocaleKeys.app.dropShelfCount.tr(store.activeDraft?.itemCount ?? 0)
          : LocaleKeys.tray.openShelf.tr(),
        symbol: "tray.full"
      ) {
        onOpenDropShelf()
      }

      trayActionButton(title: LocaleKeys.tray.sendClipboard.tr(), symbol: "doc.on.clipboard") {
        Task {
          await store.triggerClipboardSnapshotSend()
          if store.activeDraft != nil {
            onOpenDropShelf()
          }
        }
      }

      trayActionButton(title: LocaleKeys.tray.newWebSession.tr(), symbol: "globe") {
        store.focusedWebSessionId = nil
        store.showWebSessionModal = true
        onOpenMainWindow()
      }

      trayActionButton(title: LocaleKeys.tray.pairDevice.tr(), symbol: "qrcode") {
        store.showPairingModal = true
        onOpenMainWindow()
      }
    }
  }

  private func trayActionButton(
    title: String,
    symbol: String,
    action: @escaping () -> Void
  ) -> some View {
    Button(action: action) {
      HStack(spacing: 6) {
        Image(systemName: symbol)
          .font(.caption.weight(.semibold))
          .foregroundColor(DesignTokens.brandPrimary)
        Text(title)
          .font(.caption.weight(.medium))
          .foregroundColor(DesignTokens.inkPrimary)
          .lineLimit(1)
        Spacer(minLength: 0)
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 8)
      .background(DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: 8))
      .overlay(
        RoundedRectangle(cornerRadius: 8)
          .stroke(DesignTokens.borderSubtle, lineWidth: 1)
      )
    }
    .buttonStyle(.plain)
  }

  private var activeTransfersSection: some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(LocaleKeys.tray.activeTransfers.tr(store.inFlightTransfers.count))
        .font(.caption.weight(.semibold))
        .foregroundColor(DesignTokens.inkMuted)

      ForEach(store.inFlightTransfers.prefix(3)) { transfer in
        let prog = store.transferProgress[transfer.transferId]
        VStack(alignment: .leading, spacing: 4) {
          HStack(spacing: 6) {
            Text(transfer.peerDisplayName ?? LocaleKeys.common.nearbyDevice.tr())
              .font(.caption.weight(.medium))
              .foregroundColor(DesignTokens.inkPrimary)
              .lineLimit(1)
            if let proto = transfer.`protocol` {
              ProtocolBadgeView(proto: proto, highlighted: proto.isNative)
            }
            Spacer()
            Button(LocaleKeys.common.cancel.tr()) {
              Task { await store.cancelTransfer(transferId: transfer.transferId) }
            }
            .font(.caption2)
            .buttonStyle(.link)
          }
          if let prog {
            ProgressView(value: prog.fraction)
              .tint(DesignTokens.brandPrimary)
            HStack {
              Text("\(Int(prog.fraction * 100))%")
                .font(.caption2.monospacedDigit())
                .foregroundColor(DesignTokens.inkMuted)
              Spacer()
              Text(DazzDropFormatter.speed(prog.bytesPerSecond))
                .font(.caption2.monospacedDigit())
                .foregroundColor(DesignTokens.brandAccent)
            }
          } else {
            Text(transfer.state.displayName)
              .font(.caption2)
              .foregroundColor(DesignTokens.inkMuted)
          }
        }
        .padding(8)
        .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
      }
    }
  }

  private var footerRow: some View {
    HStack {
      Button(LocaleKeys.tray.openMain.tr()) {
        onOpenMainWindow()
      }
      .buttonStyle(.borderedProminent)
      .tint(DesignTokens.brandPrimary)
      .controlSize(.small)

      SwiftUI.Button(LocaleKeys.nav.tab.settings.tr()) {
        store.navigateToSettings()
        onOpenMainWindow()
      }
      .controlSize(.small)

      Spacer()

      Button(LocaleKeys.tray.quit.tr()) {
        onRequestQuit()
      }
      .controlSize(.small)
    }
  }
}
