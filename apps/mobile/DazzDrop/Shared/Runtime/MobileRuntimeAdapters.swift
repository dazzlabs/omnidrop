import Foundation

/// Bidirectional mappers between canonical `dazzdrop_runtime` DTOs and Mobile UI presentation models.
public enum MobileRuntimeMapper {
  // MARK: - Form Factor & Visual Hints

  public static func formFactor(for kind: DeviceKind, displayName: String = "") -> PeerFormFactor {
    switch kind {
    case .webGuest:
      return .web
    case .desktop:
      let lower = displayName.lowercased()
      if lower.contains("macbook") || lower.contains("laptop") || lower.contains("thinkpad") {
        return .laptop
      }
      return .desktop
    case .mobile:
      let lower = displayName.lowercased()
      if lower.contains("ipad") || lower.contains("tablet") || lower.contains("pad") {
        return .tablet
      }
      return .phone
    }
  }

  public static func itemVisual(kind: ItemKind, name: String, isClipboard: Bool = false) -> (
    symbol: MobileSymbol, tintHex: UInt32
  ) {
    switch kind {
    case .directory:
      return (.folder, 0xD97706)
    case .link:
      return (.link, 0x0284C7)
    case .text:
      return (isClipboard ? .clipboard : .textSnippet, 0x6366F1)
    case .file:
      let ext = URL(fileURLWithPath: name).pathExtension.lowercased()
      switch ext {
      case "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "bmp", "tiff":
        return (.photo, 0x008A79)
      case "mp4", "mov", "m4v", "mkv", "avi", "webm":
        return (.video, 0x7C3AED)
      case "zip", "tar", "gz", "7z", "rar":
        return (.archive, 0x0F766E)
      default:
        return (.document, 0x2563EB)
      }
    }
  }

  // MARK: - Adapters

  public static func mapAdapter(
    _ dto: ProtocolAdapterStateDTO,
    config: ProtocolAdapterConfigDTO?
  ) -> MockAdapterState {
    MockAdapterState(
      protocolKind: dto.protocolKind,
      enabled: dto.enabled,
      status: dto.status,
      directionSupport: dto.directionSupport,
      statusReasonCode: dto.statusReasonCode,
      requirePin: config?.requirePin ?? false,
      pinConfigured: config?.pinConfigured ?? false,
      supportsFiles: dto.capabilities.supportsFiles,
      supportsDirectories: dto.capabilities.supportsDirectories,
      supportsText: dto.capabilities.supportsText,
      supportsLinks: dto.capabilities.supportsLinks,
      supportsPinVerification: dto.capabilities.supportsPinVerification
    )
  }

  // MARK: - Devices

  public static func mapDevice(_ dto: DeviceDTO) -> MockNearbyDevice {
    let channels = dto.availableChannels.isEmpty ? [ChannelKind.lanDirect] : dto.availableChannels
    let hint = channels.first?.displayName ?? LocaleKeys.common.nearby.tr()
    let requiresPin = dto.endpoints.contains { endpoint in
      endpoint.protocolKind == .localsend
        && (endpoint.verificationHint?.lowercased().contains("pin") == true)
    }
    return MockNearbyDevice(
      id: dto.deviceId,
      displayName: dto.displayName,
      formFactor: formFactor(for: dto.deviceKind, displayName: dto.displayName),
      supportedProtocols: dto.supportedProtocols.isEmpty
        ? [dto.preferredProtocol] : dto.supportedProtocols,
      availableChannels: channels,
      trustLevel: dto.trustLevel,
      keyFingerprint: dto.keyFingerprint,
      publicKey: dto.publicKey,
      keyMismatch: dto.keyMismatch,
      requiresPin: requiresPin,
      expectedPin: nil,
      distanceHint: hint
    )
  }

  // MARK: - Trust Records

  public static func mapTrustRecord(_ dto: TrustRecordDTO) -> MockTrustRecord {
    let pairedLabel: String
    switch dto.pairedVia {
    case "qr_code", "qr", "pairing":
      pairedLabel = LocaleKeys.trusted.pairedVia.qr.tr()
    case "key_rebind", "reset_key_pinning":
      pairedLabel = LocaleKeys.trusted.pairedVia.rebound.tr()
    default:
      pairedLabel = dto.pairedVia ?? LocaleKeys.trusted.pairedVia.manual.tr()
    }

    let verifiedTs = dto.lastVerifiedAt ?? dto.updatedAt
    let verifiedLabel = formatTimeLabel(verifiedTs)

    return MockTrustRecord(
      id: dto.deviceId,
      displayName: dto.displayNameSnapshot,
      formFactor: formFactor(for: dto.deviceKind, displayName: dto.displayNameSnapshot),
      keyFingerprint: dto.keyFingerprint ?? "",
      trustLevel: dto.trustLevel,
      pairedVia: pairedLabel,
      lastVerifiedLabel: verifiedLabel
    )
  }

  // MARK: - Transfer Items & Draft Inputs

  public static func mapTransferItem(_ dto: TransferItemDTO) -> MockShareItem {
    let visual = itemVisual(
      kind: dto.kind,
      name: dto.name,
      isClipboard: dto.isClipboardSnapshot
    )
    let subtitle: String
    if dto.kind == .link {
      subtitle = LocaleKeys.send.files.webLink.tr()
    } else if dto.kind == .text {
      subtitle =
        dto.isClipboardSnapshot
        ? LocaleKeys.send.files.clipboardSnapshotSub.tr()
        : LocaleKeys.send.files.plainText.tr()
    } else if let mime = dto.mimeType, !mime.isEmpty {
      subtitle = mime
    } else {
      subtitle = dto.kind.displayName
    }

    return MockShareItem(
      id: dto.itemId,
      kind: dto.kind,
      name: dto.name,
      subtitle: subtitle,
      sizeBytes: dto.sizeBytes,
      symbol: visual.symbol,
      tintHex: visual.tintHex,
      inlineText: dto.inlineText,
      sourcePath: dto.sourcePath,
      finalPath: dto.finalPath,
      isClipboardSnapshot: dto.isClipboardSnapshot,
      folderItemCount: nil
    )
  }

  public static func mapShareItemToDraftInput(_ item: MockShareItem) -> DraftItemInput? {
    switch item.kind {
    case .file, .directory:
      guard let path = item.sourcePath, !path.isEmpty else {
        return nil
      }
      return DraftItemInput(
        id: item.id,
        kind: item.kind,
        name: item.name,
        sourcePath: path,
        relativePath: nil,
        inlineText: nil,
        mimeType: nil,
        sizeBytes: item.sizeBytes,
        isClipboardSnapshot: item.isClipboardSnapshot
      )
    case .text, .link:
      let text = item.inlineText ?? item.name
      guard !text.isEmpty else { return nil }
      return DraftItemInput(
        id: item.id,
        kind: item.kind,
        name: item.name,
        sourcePath: nil,
        relativePath: nil,
        inlineText: text,
        mimeType: item.kind == .link ? "text/uri-list" : "text/plain",
        sizeBytes: UInt64(text.utf8.count),
        isClipboardSnapshot: item.isClipboardSnapshot
      )
    }
  }

  public static func shareItem(fromFileURL url: URL) -> MockShareItem? {
    let standardized = url.standardizedFileURL.resolvingSymlinksInPath()
    let path = standardized.path
    var isDir: ObjCBool = false
    guard FileManager.default.fileExists(atPath: path, isDirectory: &isDir) else {
      return nil
    }
    let kind: ItemKind = isDir.boolValue ? .directory : .file
    let name = standardized.lastPathComponent
    let sizeBytes: UInt64
    var folderCount: Int?
    if isDir.boolValue {
      let contents = (try? FileManager.default.contentsOfDirectory(atPath: path)) ?? []
      folderCount = contents.count
      sizeBytes = directorySize(at: standardized)
    } else {
      let attrs = try? FileManager.default.attributesOfItem(atPath: path)
      sizeBytes = (attrs?[.size] as? NSNumber)?.uint64Value ?? 0
    }
    let visual = itemVisual(kind: kind, name: name)
    return MockShareItem(
      kind: kind,
      name: name,
      subtitle: kind.displayName,
      sizeBytes: sizeBytes,
      symbol: visual.symbol,
      tintHex: visual.tintHex,
      inlineText: nil,
      sourcePath: path,
      finalPath: nil,
      isClipboardSnapshot: false,
      folderItemCount: folderCount
    )
  }

  // MARK: - Transfers & Offers

  public static func mapTransfer(
    _ dto: TransferDTO,
    speedBytesPerSec: UInt64 = 0,
    peerDevice: DeviceDTO? = nil
  ) -> MockTransferRecord {
    let mappedItems: [MockShareItem]
    if let items = dto.items, !items.isEmpty {
      mappedItems = items.map(mapTransferItem)
    } else {
      mappedItems = [
        MockShareItem(
          kind: .file,
          name: LocaleKeys.common.itemsCount.tr(max(1, Int(dto.itemCount))),
          subtitle: (dto.protocolKind ?? dto.targetProtocol ?? .dazzdrop).displayName,
          sizeBytes: dto.totalBytes,
          symbol: .document,
          tintHex: 0x008A79
        )
      ]
    }

    let peerName =
      dto.peerDisplayName ?? peerDevice?.displayName ?? LocaleKeys.common.nearbyDevice.tr()
    let deviceKind = peerDevice?.deviceKind ?? (dto.webSessionId != nil ? .webGuest : .desktop)
    let resolvedConflict =
      dto.items?.compactMap(\.conflictResolution).first(where: { $0 != .none }) ?? .none
    let ts = dto.finishedAt ?? dto.createdAt

    return MockTransferRecord(
      id: dto.transferId,
      direction: dto.direction,
      state: dto.state,
      protocolKind: dto.protocolKind ?? dto.targetProtocol ?? .dazzdrop,
      channel: dto.channel ?? .lanDirect,
      peerId: dto.peerDeviceId ?? dto.webSessionId ?? dto.transferId,
      peerDisplayName: peerName,
      peerFormFactor: formFactor(for: deviceKind, displayName: peerName),
      items: mappedItems,
      totalBytes: dto.totalBytes,
      transferredBytes: dto.transferredBytes,
      speedBytesPerSec: speedBytesPerSec,
      verificationCode: dto.verificationCode,
      dayGroup: dayGroupKey(for: ts),
      timeLabel: formatTimeLabel(ts),
      conflictResolution: resolvedConflict,
      errorSummary: dto.errorCode.map { MobileErrorMapper.map(code: $0).message }
        ?? dto.errorMessage,
      isWebGuest: dto.webSessionId != nil || deviceKind == .webGuest
    )
  }

  public static func mapIncomingOffer(_ payload: IncomingOfferPayload) -> MockIncomingOffer {
    let mappedItems: [MockShareItem]
    if let items = payload.transfer.items, !items.isEmpty {
      mappedItems = items.map(mapTransferItem)
    } else {
      mappedItems = [
        MockShareItem(
          kind: .file,
          name: LocaleKeys.common.itemsCount.tr(max(1, Int(payload.transfer.itemCount))),
          subtitle: payload.protocolKind.displayName,
          sizeBytes: payload.transfer.totalBytes,
          symbol: .document,
          tintHex: 0x008A79
        )
      ]
    }

    let senderName =
      payload.peerDevice?.displayName ?? payload.transfer.peerDisplayName
      ?? LocaleKeys.common.nearbyDevice.tr()
    let kind = payload.peerDevice?.deviceKind ?? .desktop
    let expiresMs = payload.expiresAt ?? payload.transfer.expiresAt
    let expiresDate: Date
    if let expiresMs, expiresMs > 0 {
      expiresDate = Date(timeIntervalSince1970: TimeInterval(expiresMs) / 1000.0)
    } else {
      expiresDate = Date().addingTimeInterval(60)
    }

    return MockIncomingOffer(
      id: payload.transfer.transferId,
      peerId: payload.peerDevice?.deviceId ?? payload.transfer.peerDeviceId
        ?? payload.transfer.transferId,
      senderName: senderName,
      senderFormFactor: formFactor(for: kind, displayName: senderName),
      protocolKind: payload.protocolKind,
      channel: payload.channel,
      trustLevel: payload.peerDevice?.trustLevel ?? .untrusted,
      items: mappedItems,
      totalBytes: payload.transfer.totalBytes,
      verificationCode: payload.effectiveVerificationCode,
      expiresAt: expiresDate
    )
  }

  // MARK: - Pairing, Key Mismatch & Web Sessions

  public static func mapPairingChallenge(
    _ dto: PairingChallengeDTO,
    localFingerprint: String
  ) -> MockPairingChallenge {
    let expiresDate: Date
    if let ms = dto.expiresAt, ms > 0 {
      expiresDate = Date(timeIntervalSince1970: TimeInterval(ms) / 1000.0)
    } else {
      expiresDate = Date().addingTimeInterval(120)
    }
    return MockPairingChallenge(
      id: dto.pairingId,
      peerName: dto.resolvedDisplayName,
      formFactor: formFactor(for: dto.resolvedDeviceKind, displayName: dto.resolvedDisplayName),
      sasCode: dto.sasCode,
      peerFingerprint: dto.resolvedFingerprint,
      localFingerprint: localFingerprint,
      expiresAt: expiresDate
    )
  }

  public static func mapKeyMismatch(_ dto: KeyMismatchAlertData) -> MockKeyMismatchAlert {
    MockKeyMismatchAlert(
      id: dto.id,
      peerId: dto.deviceId,
      displayName: dto.resolvedDisplayName,
      pinnedFingerprint: dto.pinnedFingerprint,
      observedFingerprint: dto.observedFingerprint,
      observedPublicKey: dto.observedPublicKey
    )
  }

  public static func mapWebSession(
    _ dto: WebSessionDTO,
    pendingPeer: PendingWebPeerDTO? = nil,
    presetItemCount: Int = 0
  ) -> MockWebSession {
    let expiresDate = Date(timeIntervalSince1970: TimeInterval(dto.expiresAt) / 1000.0)
    return MockWebSession(
      id: dto.sessionId,
      mode: dto.mode,
      state: dto.state,
      channel: dto.channel,
      accessUrl: dto.accessUrl,
      pairingCode: dto.pairingCode,
      qrPayload: dto.qrPayload,
      pendingPeerId: pendingPeer?.pendingPeerId,
      pendingGuestLabel: pendingPeer?.pairedGuestLabel ?? pendingPeer?.remoteHint,
      connectedGuestLabel: dto.pairedGuestLabel,
      presetItemCount: presetItemCount,
      expiresAt: expiresDate
    )
  }

  // MARK: - Helpers

  public static func dayGroupKey(for timestampMs: UInt64) -> String {
    guard timestampMs > 0 else { return "今天" }
    let date = Date(timeIntervalSince1970: TimeInterval(timestampMs) / 1000.0)
    if Calendar.current.isDateInToday(date) {
      return "今天"
    }
    if Calendar.current.isDateInYesterday(date) {
      return "昨天"
    }
    return "更早"
  }

  public static func formatTimeLabel(_ timestampMs: UInt64) -> String {
    guard timestampMs > 0 else { return LocaleKeys.common.justNow.tr() }
    let date = Date(timeIntervalSince1970: TimeInterval(timestampMs) / 1000.0)
    let formatter = DateFormatter()
    formatter.dateFormat = "HH:mm"
    return formatter.string(from: date)
  }

  private static func directorySize(at url: URL) -> UInt64 {
    var total: UInt64 = 0
    if let enumerator = FileManager.default.enumerator(
      at: url,
      includingPropertiesForKeys: [.fileSizeKey],
      options: [.skipsHiddenFiles]
    ) {
      for case let fileURL as URL in enumerator {
        if let size = (try? fileURL.resourceValues(forKeys: [.fileSizeKey]).fileSize) {
          total += UInt64(max(0, size))
        }
      }
    }
    return total
  }
}
