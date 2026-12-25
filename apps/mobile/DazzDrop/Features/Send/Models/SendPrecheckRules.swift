import Foundation

/// Outcome of capability & policy validation prior to starting an outbound transfer.
public struct SendPrecheckOutcome: Equatable, Sendable {
  public let isAllowed: Bool
  public let reason: String?
  public let suggestedProtocol: ProtocolKind?

  public static let allowed = SendPrecheckOutcome(
    isAllowed: true, reason: nil, suggestedProtocol: nil)
}

/// Pure capability precheck and deterministic alternative-protocol rules (`specs/clients/mobile.md`).
public enum SendPrecheckRules {
  public static func evaluate(
    items: [MockShareItem],
    to peer: MockNearbyDevice,
    via protocolKind: ProtocolKind,
    adapters: [MockAdapterState],
    allowEncryptedRelay: Bool
  ) -> SendPrecheckOutcome {
    guard !items.isEmpty else {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: LocaleKeys.precheck.emptyItems.tr(),
        suggestedProtocol: nil
      )
    }

    guard let adapterState = adapters.first(where: { $0.protocolKind == protocolKind }) else {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: LocaleKeys.precheck.unavailable.tr(),
        suggestedProtocol: nil
      )
    }

    if !adapterState.enabled || adapterState.status == .disabled {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: LocaleKeys.precheck.disabled.tr(protocolKind.displayName),
        suggestedProtocol: compatibleAlternativeProtocol(
          for: items, on: peer, excluding: protocolKind, adapters: adapters)
      )
    }

    if adapterState.status == .unsupported || !adapterState.directionSupport.canSend {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: LocaleKeys.precheck.noSend.tr(protocolKind.displayName),
        suggestedProtocol: compatibleAlternativeProtocol(
          for: items, on: peer, excluding: protocolKind, adapters: adapters)
      )
    }

    if protocolKind == .dazzdrop, peer.primaryChannel == .encryptedRelay, !allowEncryptedRelay {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: LocaleKeys.precheck.relayDisabled.tr(),
        suggestedProtocol: nil
      )
    }

    for item in items where !adapterState.supports(itemKind: item.kind) {
      let suggested = compatibleAlternativeProtocol(
        for: items, on: peer, excluding: protocolKind, adapters: adapters)
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: LocaleKeys.precheck.unsupportedKind.tr(
          protocolKind.displayName, item.kind.displayName),
        suggestedProtocol: suggested
      )
    }

    return .allowed
  }

  public static func compatibleAlternativeProtocol(
    for items: [MockShareItem],
    on peer: MockNearbyDevice,
    excluding excluded: ProtocolKind,
    adapters: [MockAdapterState]
  ) -> ProtocolKind? {
    for proto in peer.orderedProtocols where proto != excluded {
      guard let state = adapters.first(where: { $0.protocolKind == proto }),
        state.enabled,
        state.status != .disabled,
        state.status != .unsupported,
        state.directionSupport.canSend
      else { continue }
      if items.allSatisfy({ state.supports(itemKind: $0.kind) }) {
        return proto
      }
    }
    return nil
  }
}
