import Foundation

public enum SampleData {
  public static let appVersion = "0.1.0"
  public static let buildNumber = "1"
  public static let defaultDeviceName = "我的 iPhone"
  public static let localFingerprint = "7A2F · C91E · B403 · 88D1"
  public static let defaultRelayHost = "https://omnidrop.dazzlabs.io"

  public static func initialAdapters() -> [MockAdapterState] {
    [
      MockAdapterState(
        protocolKind: .omnidrop,
        enabled: true,
        status: .available,
        directionSupport: .sendAndReceive,
        supportsFiles: true,
        supportsDirectories: true,
        supportsText: true,
        supportsLinks: true,
        supportsPinVerification: false
      ),
      MockAdapterState(
        protocolKind: .localsend,
        enabled: true,
        status: .available,
        directionSupport: .sendAndReceive,
        requirePin: false,
        pinConfigured: false,
        supportsFiles: true,
        supportsDirectories: true,
        supportsText: true,
        supportsLinks: true,
        supportsPinVerification: true
      ),
      MockAdapterState(
        protocolKind: .quickShare,
        enabled: true,
        status: .available,
        directionSupport: .sendAndReceive,
        supportsFiles: true,
        supportsDirectories: false,
        supportsText: true,
        supportsLinks: true,
        supportsPinVerification: false
      ),
      MockAdapterState(
        protocolKind: .airdrop,
        enabled: true,
        status: .available,
        directionSupport: .sendAndReceive,
        supportsFiles: true,
        supportsDirectories: false,
        supportsText: false,
        supportsLinks: true,
        supportsPinVerification: false
      ),
    ]
  }

  public static func initialNearbyDevices() -> [MockNearbyDevice] {
    [
      MockNearbyDevice(
        id: "peer-macbook-pro",
        displayName: "MacBook Pro",
        formFactor: .laptop,
        supportedProtocols: [.omnidrop, .airdrop, .localsend],
        availableChannels: [.lanDirect, .proximityDirect],
        trustLevel: .trusted,
        keyFingerprint: "3D91 · 8A04 · F12C · 66B0",
        distanceHint: "同局域网"
      ),
      MockNearbyDevice(
        id: "peer-pixel-10",
        displayName: "Pixel 10",
        formFactor: .phone,
        supportedProtocols: [.omnidrop, .quickShare, .localsend],
        availableChannels: [.lanDirect, .proximityDirect],
        trustLevel: .trusted,
        keyFingerprint: "9E4B · 21F7 · 08AA · 51C3",
        distanceHint: "近场直连"
      ),
      MockNearbyDevice(
        id: "peer-ipad-air",
        displayName: "会议室 iPad",
        formFactor: .tablet,
        supportedProtocols: [.airdrop],
        availableChannels: [.proximityDirect],
        trustLevel: .untrusted,
        distanceHint: "隔空投送"
      ),
      MockNearbyDevice(
        id: "peer-win-workstation",
        displayName: "Windows 工作站",
        formFactor: .desktop,
        supportedProtocols: [.localsend, .quickShare],
        availableChannels: [.lanDirect],
        trustLevel: .untrusted,
        requiresPin: true,
        expectedPin: "2026",
        distanceHint: "需接收码"
      ),
      MockNearbyDevice(
        id: "peer-studio-mini",
        displayName: "Studio Mac mini",
        formFactor: .desktop,
        supportedProtocols: [.omnidrop],
        availableChannels: [.encryptedRelay],
        trustLevel: .untrusted,
        keyFingerprint: "C218 · 77D0 · 4E9F · 102A",
        distanceHint: "加密中继"
      ),
    ]
  }

  public static func initialTrustRecords() -> [MockTrustRecord] {
    [
      MockTrustRecord(
        id: "peer-macbook-pro",
        displayName: "MacBook Pro",
        formFactor: .laptop,
        keyFingerprint: "3D91 · 8A04 · F12C · 66B0",
        trustLevel: .trusted,
        pairedVia: "局域网扫码配对",
        lastVerifiedLabel: "今天 14:10"
      ),
      MockTrustRecord(
        id: "peer-pixel-10",
        displayName: "Pixel 10",
        formFactor: .phone,
        keyFingerprint: "9E4B · 21F7 · 08AA · 51C3",
        trustLevel: .trusted,
        pairedVia: "短码核验配对",
        lastVerifiedLabel: "昨天 21:35"
      ),
      MockTrustRecord(
        id: "peer-guest-laptop",
        displayName: "访客笔记本",
        formFactor: .laptop,
        keyFingerprint: "41AA · 09F2 · 7B3E · 9901",
        trustLevel: .blocked,
        pairedVia: "局域网发现",
        lastVerifiedLabel: "3 天前"
      ),
    ]
  }

  /// Selectable mock media, documents, folders, and snippets for the Send picker.
  public static func pickerCatalog() -> [MockShareItem] {
    [
      MockShareItem(
        id: "sample-photo-1",
        kind: .file,
        name: "IMG_4821.HEIC",
        subtitle: "照片 · 4032×3024",
        sizeBytes: 4_820_000,
        symbolName: "photo.fill",
        tintHex: 0x0EA5E9
      ),
      MockShareItem(
        id: "sample-photo-2",
        kind: .file,
        name: "桌面设计稿预览.png",
        subtitle: "截图 · PNG",
        sizeBytes: 2_340_000,
        symbolName: "photo.on.rectangle.angled",
        tintHex: 0x6366F1
      ),
      MockShareItem(
        id: "sample-video-1",
        kind: .file,
        name: "海边日落_4K.mov",
        subtitle: "视频 · 00:42",
        sizeBytes: 68_400_000,
        symbolName: "video.fill",
        tintHex: 0xEC4899
      ),
      MockShareItem(
        id: "sample-doc-1",
        kind: .file,
        name: "产品交互方案_v2.pdf",
        subtitle: "PDF 文档 · 24 页",
        sizeBytes: 12_650_000,
        symbolName: "doc.text.fill",
        tintHex: 0xD95826
      ),
      MockShareItem(
        id: "sample-zip-1",
        kind: .file,
        name: "品牌图标资源包.zip",
        subtitle: "压缩归档",
        sizeBytes: 28_900_000,
        symbolName: "doc.zipper",
        tintHex: 0xD4831A
      ),
      MockShareItem(
        id: "sample-folder-1",
        kind: .directory,
        name: "项目素材文件夹",
        subtitle: "文件夹 · 12 个文件",
        sizeBytes: 94_200_000,
        symbolName: "folder.fill",
        tintHex: 0x008A79,
        folderItemCount: 12
      ),
    ]
  }

  public static func initialTransfers() -> [MockTransferRecord] {
    [
      MockTransferRecord(
        id: "tx-1",
        direction: .incoming,
        state: .completed,
        protocolKind: .omnidrop,
        channel: .lanDirect,
        peerId: "peer-macbook-pro",
        peerDisplayName: "MacBook Pro",
        peerFormFactor: .laptop,
        items: [
          MockShareItem(
            id: "tx-1-item-1",
            kind: .file,
            name: "IMG_GoldenRetriever.jpg",
            subtitle: "照片 · 3.8 MB",
            sizeBytes: 3_840_000,
            symbolName: "photo.fill",
            tintHex: 0x1B8F5E
          ),
          MockShareItem(
            id: "tx-1-item-2",
            kind: .file,
            name: "周末露营合影.heic",
            subtitle: "照片 · 4.2 MB",
            sizeBytes: 4_200_000,
            symbolName: "photo.fill",
            tintHex: 0x0EA5E9
          ),
        ],
        totalBytes: 8_040_000,
        transferredBytes: 8_040_000,
        dayGroup: "今天",
        timeLabel: "14:26"
      ),
      MockTransferRecord(
        id: "tx-2",
        direction: .incoming,
        state: .completed,
        protocolKind: .quickShare,
        channel: .proximityDirect,
        peerId: "peer-pixel-10",
        peerDisplayName: "Pixel 10",
        peerFormFactor: .phone,
        items: [
          MockShareItem(
            id: "tx-2-item-1",
            kind: .file,
            name: "会议白板记录.pdf",
            subtitle: "PDF 文档",
            sizeBytes: 5_420_000,
            symbolName: "doc.text.fill",
            tintHex: 0xD95826
          )
        ],
        totalBytes: 5_420_000,
        transferredBytes: 5_420_000,
        dayGroup: "今天",
        timeLabel: "11:18"
      ),
      MockTransferRecord(
        id: "tx-3",
        direction: .outgoing,
        state: .completed,
        protocolKind: .omnidrop,
        channel: .lanDirect,
        peerId: "peer-macbook-pro",
        peerDisplayName: "MacBook Pro",
        peerFormFactor: .laptop,
        items: [
          MockShareItem(
            id: "tx-3-item-1",
            kind: .text,
            name: "剪贴板文本快照",
            subtitle: "纯文本",
            sizeBytes: 128,
            symbolName: "doc.on.clipboard",
            tintHex: 0x6366F1,
            inlineText: "ssh -L 8080:localhost:8080 dev@studio.local # 联调端口转发命令",
            isClipboardSnapshot: true
          )
        ],
        totalBytes: 128,
        transferredBytes: 128,
        dayGroup: "今天",
        timeLabel: "09:45"
      ),
      MockTransferRecord(
        id: "tx-4",
        direction: .incoming,
        state: .completed,
        protocolKind: .omnidrop,
        channel: .webLocal,
        peerId: "web-guest-1",
        peerDisplayName: "Chrome 访客",
        peerFormFactor: .web,
        items: [
          MockShareItem(
            id: "tx-4-item-1",
            kind: .link,
            name: "OmniDrop 设计规范链接",
            subtitle: "网页链接",
            sizeBytes: 42,
            symbolName: "link",
            tintHex: 0x0284C7,
            inlineText: "https://omnidrop.dazzlabs.io/docs/mobile"
          )
        ],
        totalBytes: 42,
        transferredBytes: 42,
        dayGroup: "昨天",
        timeLabel: "20:14",
        isWebGuest: true
      ),
      MockTransferRecord(
        id: "tx-5",
        direction: .outgoing,
        state: .completed,
        protocolKind: .airdrop,
        channel: .proximityDirect,
        peerId: "peer-ipad-air",
        peerDisplayName: "会议室 iPad",
        peerFormFactor: .tablet,
        items: [
          MockShareItem(
            id: "tx-5-item-1",
            kind: .file,
            name: "Q4_复盘演示文稿.key",
            subtitle: "演示文稿",
            sizeBytes: 34_600_000,
            symbolName: "doc.fill",
            tintHex: 0x2563EB
          )
        ],
        totalBytes: 34_600_000,
        transferredBytes: 34_600_000,
        dayGroup: "昨天",
        timeLabel: "16:30"
      ),
      MockTransferRecord(
        id: "tx-6",
        direction: .incoming,
        state: .completed,
        protocolKind: .localsend,
        channel: .lanDirect,
        peerId: "peer-win-workstation",
        peerDisplayName: "Windows 工作站",
        peerFormFactor: .desktop,
        items: [
          MockShareItem(
            id: "tx-6-item-1",
            kind: .directory,
            name: "日志导出_1224",
            subtitle: "文件夹 · 6 个文件",
            sizeBytes: 18_300_000,
            symbolName: "folder.fill",
            tintHex: 0x16A34A,
            folderItemCount: 6
          )
        ],
        totalBytes: 18_300_000,
        transferredBytes: 18_300_000,
        dayGroup: "昨天",
        timeLabel: "10:05",
        conflictResolution: .renamed
      ),
    ]
  }

  public static func sampleIncomingOffer(kind: ProtocolKind) -> MockIncomingOffer {
    switch kind {
    case .quickShare:
      return MockIncomingOffer(
        peerId: "peer-pixel-10",
        senderName: "Pixel 10",
        senderFormFactor: .phone,
        protocolKind: .quickShare,
        channel: .proximityDirect,
        trustLevel: .untrusted,
        items: [
          MockShareItem(
            kind: .file,
            name: "PXL_20261225_143500.jpg",
            subtitle: "照片 · 原图",
            sizeBytes: 6_480_000,
            symbolName: "photo.fill",
            tintHex: 0x2563EB
          ),
          MockShareItem(
            kind: .file,
            name: "PXL_20261225_143518.jpg",
            subtitle: "照片 · 原图",
            sizeBytes: 5_910_000,
            symbolName: "photo.fill",
            tintHex: 0x2563EB
          ),
        ],
        totalBytes: 12_390_000,
        verificationCode: "4829",
        expiresAt: Date().addingTimeInterval(60)
      )
    case .airdrop:
      return MockIncomingOffer(
        peerId: "peer-ipad-air",
        senderName: "会议室 iPad",
        senderFormFactor: .tablet,
        protocolKind: .airdrop,
        channel: .proximityDirect,
        trustLevel: .untrusted,
        items: [
          MockShareItem(
            kind: .file,
            name: "手绘草图_白板.png",
            subtitle: "PNG 图片",
            sizeBytes: 3_150_000,
            symbolName: "photo.fill",
            tintHex: 0x0EA5E9
          )
        ],
        totalBytes: 3_150_000,
        verificationCode: nil,
        expiresAt: Date().addingTimeInterval(60)
      )
    case .localsend:
      return MockIncomingOffer(
        peerId: "peer-win-workstation",
        senderName: "Windows 工作站",
        senderFormFactor: .desktop,
        protocolKind: .localsend,
        channel: .lanDirect,
        trustLevel: .untrusted,
        items: [
          MockShareItem(
            kind: .file,
            name: "项目构建产物.zip",
            subtitle: "压缩包",
            sizeBytes: 24_700_000,
            symbolName: "doc.zipper",
            tintHex: 0x16A34A
          )
        ],
        totalBytes: 24_700_000,
        verificationCode: nil,
        expiresAt: Date().addingTimeInterval(60)
      )
    case .omnidrop:
      return MockIncomingOffer(
        peerId: "peer-macbook-pro",
        senderName: "MacBook Pro",
        senderFormFactor: .laptop,
        protocolKind: .omnidrop,
        channel: .lanDirect,
        trustLevel: .trusted,
        items: [
          MockShareItem(
            kind: .file,
            name: "发布说明_v1.2.pdf",
            subtitle: "PDF 文档",
            sizeBytes: 9_820_000,
            symbolName: "doc.text.fill",
            tintHex: 0x008A79
          )
        ],
        totalBytes: 9_820_000,
        verificationCode: nil,
        expiresAt: Date().addingTimeInterval(60)
      )
    }
  }
}
