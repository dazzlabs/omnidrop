import Foundation
import SwiftUI

/// Feature store managing incoming transfer offers and active receive progress.
@MainActor
public final class ReceiveTransferController: ObservableObject {
  @Published public var activeIncomingTransfer: MockTransferRecord?
  @Published public var lastCompletedReceive: MockTransferRecord?
  @Published public var pendingIncomingOffer: MockIncomingOffer?
  @Published public var presentedIncomingOfferSheet: MockIncomingOffer?

  private var receiveTask: Task<Void, Never>?

  public var hasInFlightTransfer: Bool {
    activeIncomingTransfer?.state.isInFlight == true
  }

  public init() {}

  deinit {
    receiveTask?.cancel()
  }

  public func triggerSampleOffer(
    protocolKind: ProtocolKind,
    activeTab: MobileTab,
    autoAcceptPolicy: AutoAcceptPolicy,
    defaultConflictPolicy: ConflictPolicy,
    onHistoryAppend: @escaping (MockTransferRecord) -> Void,
    onKeepAwakeSync: @escaping () -> Void,
    onToast: @escaping (String, MobileSymbol, Bool) -> Void
  ) {
    if autoAcceptPolicy == .neverReceive {
      onToast(LocaleKeys.toast.receivePausedIgnored.tr(), .eyeOff, false)
      return
    }

    let offer = SampleData.sampleIncomingOffer(kind: protocolKind)

    // Spec invariant: ONLY trusted DazzDrop peers may auto-accept under `trustedOnly`.
    // Third-party protocols ALWAYS require manual confirmation.
    if autoAcceptPolicy == .trustedOnly,
      offer.protocolKind == .dazzdrop,
      offer.trustLevel == .trusted
    {
      onToast(LocaleKeys.toast.trustedAutoAccept.tr(offer.senderName), .shieldCheck, false)
      acceptOffer(
        offer,
        conflictOverride: nil,
        defaultConflictPolicy: defaultConflictPolicy,
        verificationConfirmed: true,
        onHistoryAppend: onHistoryAppend,
        onKeepAwakeSync: onKeepAwakeSync,
        onToast: onToast
      )
      return
    }

    pendingIncomingOffer = offer
    lastCompletedReceive = nil
    if activeTab != .receive {
      presentedIncomingOfferSheet = offer
    }
  }

  public func acceptOffer(
    _ offer: MockIncomingOffer,
    conflictOverride: ConflictPolicy?,
    defaultConflictPolicy: ConflictPolicy,
    verificationConfirmed: Bool,
    onHistoryAppend: @escaping (MockTransferRecord) -> Void,
    onKeepAwakeSync: @escaping () -> Void,
    onToast: @escaping (String, MobileSymbol, Bool) -> Void
  ) {
    if offer.verificationCode != nil && !verificationConfirmed {
      onToast(LocaleKeys.toast.verifyCodeRequired.tr(), .warningFilled, true)
      return
    }

    pendingIncomingOffer = nil
    presentedIncomingOfferSheet = nil

    let resolution: ConflictResolution =
      (conflictOverride ?? defaultConflictPolicy) == .autoRename ? .none : .overwritten
    let record = MockTransferRecord(
      direction: .incoming,
      state: .transferring,
      protocolKind: offer.protocolKind,
      channel: offer.channel,
      peerId: offer.peerId,
      peerDisplayName: offer.senderName,
      peerFormFactor: offer.senderFormFactor,
      items: offer.items,
      totalBytes: offer.totalBytes,
      transferredBytes: 0,
      speedBytesPerSec: 38_400_000,
      dayGroup: "今天",
      timeLabel: Self.currentTimeString(),
      conflictResolution: resolution
    )

    activeIncomingTransfer = record
    lastCompletedReceive = nil
    PlatformScreenAwake.setKeepAwake(true)

    receiveTask?.cancel()
    receiveTask = Task { [weak self] in
      guard let self else { return }
      let steps = 10
      for step in 1...steps {
        try? await Task.sleep(nanoseconds: 230_000_000)
        guard !Task.isCancelled else { return }
        let ratio = Double(step) / Double(steps)
        let bytes = UInt64(Double(offer.totalBytes) * ratio)
        let speed = UInt64(36_000_000 + (step % 3) * 4_800_000)
        self.activeIncomingTransfer?.transferredBytes = bytes
        self.activeIncomingTransfer?.speedBytesPerSec = speed
      }

      self.activeIncomingTransfer?.state = .verifying
      try? await Task.sleep(nanoseconds: 350_000_000)
      guard !Task.isCancelled else { return }

      var completed = record
      completed.state = .completed
      completed.transferredBytes = offer.totalBytes
      completed.speedBytesPerSec = 0

      self.activeIncomingTransfer = nil
      self.lastCompletedReceive = completed
      onHistoryAppend(completed)
      onKeepAwakeSync()
      onToast(LocaleKeys.toast.receivedFrom.tr(offer.senderName), .checkmark, false)
    }
  }

  public func rejectOffer(
    _ offer: MockIncomingOffer,
    onHistoryAppend: (MockTransferRecord) -> Void,
    onToast: (String, MobileSymbol, Bool) -> Void
  ) {
    pendingIncomingOffer = nil
    presentedIncomingOfferSheet = nil
    let rejected = MockTransferRecord(
      direction: .incoming,
      state: .rejected,
      protocolKind: offer.protocolKind,
      channel: offer.channel,
      peerId: offer.peerId,
      peerDisplayName: offer.senderName,
      peerFormFactor: offer.senderFormFactor,
      items: offer.items,
      totalBytes: offer.totalBytes,
      transferredBytes: 0,
      dayGroup: "今天",
      timeLabel: Self.currentTimeString()
    )
    onHistoryAppend(rejected)
    onToast(LocaleKeys.toast.rejectedFrom.tr(offer.senderName), .dismiss, false)
  }

  public func cancelActiveTransfer(
    onHistoryAppend: (MockTransferRecord) -> Void,
    onKeepAwakeSync: () -> Void,
    onToast: (String, MobileSymbol, Bool) -> Void
  ) {
    receiveTask?.cancel()
    receiveTask = nil
    if var current = activeIncomingTransfer {
      activeIncomingTransfer = nil
      current.state = .cancelled
      onHistoryAppend(current)
      onToast(LocaleKeys.toast.receiveCancelled.tr(), .dismiss, false)
    }
    onKeepAwakeSync()
  }

  public func clearOffersForBlockedPeer(peerId: String) {
    if pendingIncomingOffer?.peerId == peerId && pendingIncomingOffer?.protocolKind == .dazzdrop {
      pendingIncomingOffer = nil
      presentedIncomingOfferSheet = nil
    }
  }

  public func reset() {
    receiveTask?.cancel()
    receiveTask = nil
    activeIncomingTransfer = nil
    lastCompletedReceive = nil
    pendingIncomingOffer = nil
    presentedIncomingOfferSheet = nil
  }

  private static func currentTimeString() -> String {
    let formatter = DateFormatter()
    formatter.dateFormat = "HH:mm"
    return formatter.string(from: Date())
  }
}
