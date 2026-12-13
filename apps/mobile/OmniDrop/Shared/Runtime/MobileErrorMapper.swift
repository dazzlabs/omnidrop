import Foundation

/// Suggested user recovery action mapped from canonical runtime error codes.
public enum MobileErrorRecoveryAction: Equatable, Sendable {
  case none
  case openSystemSettings
  case openAppSettings
  case openTrustTab
  case retry
}

/// Natural Simplified Chinese user-facing error representation (zero internal jargon).
public struct MobileUserError: Equatable, Identifiable, Sendable {
  public let id: String
  public let title: String
  public let message: String
  public let recoveryAction: MobileErrorRecoveryAction
  public let recoveryButtonTitle: String?
  public let technicalCode: String
  public let technicalDetail: String
  public let isStaleSilent: Bool

  public init(
    id: String = UUID().uuidString,
    title: String,
    message: String,
    recoveryAction: MobileErrorRecoveryAction = .none,
    recoveryButtonTitle: String? = nil,
    technicalCode: String,
    technicalDetail: String,
    isStaleSilent: Bool = false
  ) {
    self.id = id
    self.title = title
    self.message = message
    self.recoveryAction = recoveryAction
    self.recoveryButtonTitle = recoveryButtonTitle
    self.technicalCode = technicalCode
    self.technicalDetail = technicalDetail
    self.isStaleSilent = isStaleSilent
  }
}

/// Maps canonical runtime error codes (`specs/clients/mobile.md` §7.3) into natural Simplified Chinese copy.
public enum MobileErrorMapper {
  public static func map(_ error: Error) -> MobileUserError {
    if let runtimeError = error as? MobileRuntimeError {
      return map(code: runtimeError.code, rawMessage: runtimeError.message)
    }
    return MobileUserError(
      title: "操作未完成",
      message: "请稍后重试。",
      recoveryAction: .retry,
      recoveryButtonTitle: "重试",
      technicalCode: "CLIENT_ERROR",
      technicalDetail: error.localizedDescription
    )
  }

  public static func map(code: String, rawMessage: String = "") -> MobileUserError {
    switch code {
    case "ADAPTER_UNSUPPORTED_ON_HOST":
      return MobileUserError(
        title: "当前设备不支持此互通协议",
        message: "当前设备系统或硬件不支持此互通协议，请使用已开启的其他协议或免安装网页分享。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "ADAPTER_DISABLED_BY_USER":
      return MobileUserError(
        title: "互通协议已关闭",
        message: "该互通协议已在设置中关闭，无法通过它收发。",
        recoveryAction: .openAppSettings,
        recoveryButtonTitle: "前往设置开启",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "ADAPTER_CAPABILITY_UNSUPPORTED":
      return MobileUserError(
        title: "所选协议不支持此类内容",
        message: "当前所选协议不支持发送此类内容（例如文件夹或纯文本）或当前仅支持单向传输，请改选 OmniDrop 协议或调整所选内容。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "ADAPTER_BLUETOOTH_REQUIRED":
      return MobileUserError(
        title: "需要开启蓝牙与附近权限",
        message: "此互通协议需要开启蓝牙并授予附近设备权限，不影响局域网直连传输。",
        recoveryAction: .openSystemSettings,
        recoveryButtonTitle: "前往系统设置",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "ADAPTER_WIFI_DIRECT_UNAVAILABLE":
      return MobileUserError(
        title: "近场无线直连暂不可用",
        message: "当前无法建立近场无线直连，请确认无线网络已开启且未被占用，或改选同局域网可用协议。",
        recoveryAction: .retry,
        recoveryButtonTitle: "重试",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "ADAPTER_PROTOCOL_INCOMPATIBLE":
      return MobileUserError(
        title: "对方不兼容所选协议",
        message: "对方设备不兼容当前所选协议，或该连接入口已变更。请刷新附近设备列表或核对手动输入的地址后重试。",
        recoveryAction: .retry,
        recoveryButtonTitle: "刷新重试",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "ADAPTER_PIN_REQUIRED":
      return MobileUserError(
        title: "需要输入接收验证码",
        message: "对方已开启接收验证码保护，请输入对方设备上的验证码。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "ADAPTER_PIN_INVALID":
      return MobileUserError(
        title: "接收验证码不正确",
        message: "输入的接收验证码不正确，对方已拒绝此次请求，请向对方确认后重试。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "TRUST_KEY_MISMATCH":
      return MobileUserError(
        title: "安全警告：设备身份密钥已变更",
        message: "该设备的身份密钥与之前钉扎的记录不匹配，已自动阻止连接。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "TRUST_PEER_BLOCKED":
      return MobileUserError(
        title: "该设备已被屏蔽",
        message: "该设备位于屏蔽列表中，无法发起传输。如需恢复，请在设备与信任页面解除屏蔽。",
        recoveryAction: .openTrustTab,
        recoveryButtonTitle: "查看设备与信任",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "DISCOVERY_PERMISSION_DENIED":
      return MobileUserError(
        title: "缺少局域网访问权限",
        message: "缺少局域网访问权限，无法自动发现附近设备。你仍可通过扫码配对或加密中继收发。",
        recoveryAction: .openSystemSettings,
        recoveryButtonTitle: "前往系统设置",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "DISCOVERY_UNAVAILABLE":
      return MobileUserError(
        title: "附近设备发现暂不可用",
        message: "当前网络环境暂不支持自动发现附近设备，请检查 Wi-Fi 连接或使用手动地址连接。",
        recoveryAction: .retry,
        recoveryButtonTitle: "重试",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "RELAY_DISABLED_BY_POLICY":
      return MobileUserError(
        title: "加密中继已关闭",
        message: "当前无法局域网直连，且设置中已关闭加密中继。请前往设置开启加密中继或切换至同一局域网。",
        recoveryAction: .openAppSettings,
        recoveryButtonTitle: "前往设置",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "RELAY_UNREACHABLE":
      return MobileUserError(
        title: "无法连接加密中继服务",
        message: "暂时无法连接到加密中继服务器，请检查网络或确认双方位于同一局域网。",
        recoveryAction: .retry,
        recoveryButtonTitle: "重试",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "TRANSFER_REJECTED_BY_POLICY":
      return MobileUserError(
        title: "请求被接收策略拒绝",
        message: "对方当前暂停接收，或本机设置已停用网页会话功能。",
        recoveryAction: .openAppSettings,
        recoveryButtonTitle: "检查设置",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "RATE_LIMITED", "RELAY_RATE_LIMITED":
      return MobileUserError(
        title: "操作过于频繁",
        message: "请求过于频繁或验证码错误次数过多，请稍后再试。",
        recoveryAction: .retry,
        recoveryButtonTitle: "稍后重试",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "STORAGE_PATH_NOT_WRITABLE":
      return MobileUserError(
        title: "保存目录不可写",
        message: "所选保存目录不可写或已失效，请检查应用存储空间与保存目录设置。",
        recoveryAction: .openAppSettings,
        recoveryButtonTitle: "检查设置",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "STORAGE_INSUFFICIENT_SPACE":
      return MobileUserError(
        title: "设备存储空间不足",
        message: "设备剩余空间不足，无法接收这批文件，请清理存储空间后重试。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "STORAGE_ITEM_NOT_FOUND":
      return MobileUserError(
        title: "找不到要发送的文件",
        message: "选中的文件已移动或无法读取，请重新选择后再发送。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "INTEGRITY_HASH_MISMATCH", "INTEGRITY_SIZE_MISMATCH":
      return MobileUserError(
        title: "文件校验未通过",
        message: "文件完整性校验未通过，已自动清除未完成文件，请重新发起传输。",
        recoveryAction: .retry,
        recoveryButtonTitle: "重新发送",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "RUNTIME_INTERRUPTED":
      return MobileUserError(
        title: "传输因应用中断而停止",
        message: "应用曾退出或被系统中断，未完成传输已中止，可点击重新发送。",
        recoveryAction: .retry,
        recoveryButtonTitle: "重新发送",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "STALE_OPERATION_REJECTED", "INVALID_STATE_TRANSITION":
      return MobileUserError(
        title: "请求已结束",
        message: "该传输或配对请求已结束。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage,
        isStaleSilent: true
      )

    case "PAIRING_INVALID_PAYLOAD":
      return MobileUserError(
        title: "配对码无效",
        message: "二维码内容或配对码格式不正确，请重新扫描或核对后输入。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "PAIRING_CODE_EXPIRED":
      return MobileUserError(
        title: "配对邀请已过期",
        message: "该配对邀请已过期，请在对方设备上重新生成邀请。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "PAIRING_VERIFICATION_FAILED":
      return MobileUserError(
        title: "配对校验失败",
        message: "双方安全校验未通过，请重新发起配对并核对验证码。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "PAIRING_REJECTED_BY_USER":
      return MobileUserError(
        title: "对方已取消配对",
        message: "对方取消了本次配对请求。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "NETWORK_UNREACHABLE", "CONNECTION_REFUSED", "CONNECTION_RESET", "PEER_OFFLINE",
      "PEER_NOT_FOUND":
      return MobileUserError(
        title: "无法连接到对方设备",
        message: "目标设备当前离线或网络不可达，请确认双方在同一网络并刷新列表后重试。",
        recoveryAction: .retry,
        recoveryButtonTitle: "重试",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "CHANNEL_UNAVAILABLE":
      return MobileUserError(
        title: "当前通道暂不可用",
        message: "该功能所需的传输通道在当前版本或网络环境下暂不可用。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "INVALID_ARGUMENT":
      return MobileUserError(
        title: "输入内容有误",
        message: "请检查填写内容是否完整且格式正确后重试。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "TIMEOUT_OFFER_EXPIRED", "TIMEOUT_TRANSFER_IDLE":
      return MobileUserError(
        title: "等待超时",
        message: "对方长时间未响应，本次请求已超时结束。",
        recoveryAction: .retry,
        recoveryButtonTitle: "重试",
        technicalCode: code,
        technicalDetail: rawMessage
      )

    case "TRANSFER_CANCELLED_LOCAL", "TRANSFER_CANCELLED_REMOTE":
      return MobileUserError(
        title: "传输已取消",
        message: "本次传输已取消，未完成文件已清理。",
        recoveryAction: .none,
        technicalCode: code,
        technicalDetail: rawMessage
      )

    default:
      return MobileUserError(
        title: "操作未成功",
        message: "未能完成当前操作，请检查网络或稍后重试。",
        recoveryAction: .retry,
        recoveryButtonTitle: "重试",
        technicalCode: code,
        technicalDetail: rawMessage
      )
    }
  }

  /// Short friendly hint for an adapter's `status_reason_code` in Settings & Nearby banners.
  public static func adapterReasonHint(code: String?) -> String? {
    guard let code, !code.isEmpty else { return nil }
    switch code {
    case "ADAPTER_UNSUPPORTED_ON_HOST":
      return "当前设备系统不支持此互通协议"
    case "ADAPTER_DISABLED_BY_USER":
      return "已在设置中关闭"
    case "ADAPTER_BLUETOOTH_REQUIRED":
      return "需要开启蓝牙并授予权限以发现附近互通设备"
    case "ADAPTER_WIFI_DIRECT_UNAVAILABLE":
      return "当前无法建立近场无线直连，请开启无线网络或稍后重试"
    case "DISCOVERY_PERMISSION_DENIED":
      return "缺少局域网访问权限，跨网加密中继与扫码配对仍可按策略使用"
    default:
      return nil
    }
  }
}
