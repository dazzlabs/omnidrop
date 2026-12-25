import Foundation
import dazzdrop_runtime

enum ErrorRecoveryAction: Equatable {
  case none
  case openSettingsProtocols
  case openSettingsNetwork
  case openSettingsReceive
  case openSystemSettings
  case reconnectRuntime
  case retry
}

struct UserFriendlyError: Equatable, Identifiable {
  let id = UUID()
  let code: String
  let title: String
  let message: String
  let recoveryHint: String?
  let action: ErrorRecoveryAction
  let isSilentStale: Bool
}

/// Maps canonical runtime error codes and FFI errors to natural Simplified Chinese copy
/// without leaking internal protocol, storage, or wire jargon.
enum RuntimeErrorMapper {
  static func map(_ error: Error) -> UserFriendlyError {
    if let ffiError = error as? RuntimeFfiError {
      switch ffiError {
      case .Control(let code, _, _, _):
        return mapCode(code)
      case .Transport(let code, _):
        return mapCode(code)
      case .InvalidArgument:
        return mapCode("INVALID_ARGUMENT")
      }
    }
    return UserFriendlyError(
      code: "INTERNAL_ERROR",
      title: "操作未能完成",
      message: "本地服务处理请求时遇到问题，请稍后重试。",
      recoveryHint: "如问题持续存在，可尝试重新连接本地服务。",
      action: .retry,
      isSilentStale: false
    )
  }

  static func mapCode(_ code: String) -> UserFriendlyError {
    switch code {
    // Protocol Adapters
    case "ADAPTER_UNSUPPORTED_ON_HOST":
      return make(
        code,
        "当前设备不支持此协议",
        "当前设备的硬件或系统不支持该互通协议。",
        "请改用 DazzDrop 或其他可用协议。",
        .openSettingsProtocols
      )
    case "ADAPTER_DISABLED_BY_USER":
      return make(
        code,
        "互通协议已停用",
        "该互通协议当前已在设置中关闭。",
        "前往设置开启此协议，或改选其他可用协议。",
        .openSettingsProtocols
      )
    case "ADAPTER_CAPABILITY_UNSUPPORTED":
      return make(
        code,
        "所选协议不支持当前内容",
        "所选协议不支持当前内容类型、方向或操作（例如不支持直接发送文件夹或纯文本）。",
        "请改用支持该内容的协议（如 DazzDrop 或 LocalSend），或调整待发内容。",
        .none
      )
    case "ADAPTER_BLUETOOTH_REQUIRED":
      return make(
        code,
        "需要开启蓝牙权限",
        "该互通协议需要开启蓝牙并授予蓝牙权限以发现附近设备。",
        "请在系统设置中开启蓝牙并授权后重试。",
        .openSystemSettings
      )
    case "ADAPTER_WIFI_DIRECT_UNAVAILABLE":
      return make(
        code,
        "近场无线直连暂不可用",
        "当前无法建立近场无线直连（无线网络可能关闭或被系统占用）。",
        "请确认无线网络已开启，或连接至同一局域网后重试。",
        .openSystemSettings
      )
    case "ADAPTER_PROTOCOL_INCOMPATIBLE":
      return make(
        code,
        "对方协议不兼容",
        "对方设备不支持所选协议或协议版本不兼容。",
        "请确认对方已开启对应功能，或改选对方支持的其他协议。",
        .none
      )
    case "ADAPTER_PIN_REQUIRED":
      return make(
        code,
        "需要接收端 PIN 码",
        "对方设备已开启接收 PIN 保护，需要输入 PIN 码后才能发送。",
        "请输入对方提供的 PIN 码后重新发送。",
        .none
      )
    case "ADAPTER_PIN_INVALID":
      return make(
        code,
        "PIN 码不正确",
        "输入的接收 PIN 码不正确，已被对方拒绝。",
        "请核对接收端显示的 PIN 码后重新输入。",
        .none
      )

    // Network
    case "PEER_OFFLINE":
      return make(
        code,
        "对方设备不在线",
        "对方设备当前不在线（仅支持双方同时在线传输）。",
        "请确认对方已打开应用，或改用网页会话分享。",
        .retry
      )
    case "NETWORK_UNREACHABLE", "CONNECTION_REFUSED", "CHANNEL_UNAVAILABLE":
      return make(
        code,
        "无法连接到目标设备",
        "无法建立到目标设备的连接，或当前传输通道不可用。",
        "请检查网络连接后重试；若局域网隔离，可尝试手动输入地址或开启加密中继。",
        .openSettingsNetwork
      )
    case "CONNECTION_RESET", "TIMEOUT_TRANSFER_IDLE", "TIMEOUT_HANDSHAKE":
      return make(
        code,
        "传输连接已中断",
        "传输途中连接断开或超时，未完成的文件已自动清理。",
        "您可以点击“重新发送”发起新的传输。",
        .retry
      )

    // Discovery
    case "DISCOVERY_PERMISSION_DENIED":
      return make(
        code,
        "缺少附近设备发现权限",
        "缺少局域网或附近设备发现权限，无法自动发现周边设备。",
        "请前往系统权限设置授权，或使用手动地址与扫码配对连接。",
        .openSystemSettings
      )
    case "DISCOVERY_UNAVAILABLE":
      return make(
        code,
        "附近自动发现受限",
        "当前网络环境限制了附近设备自动发现。",
        "可使用“手动输入地址”或“扫码/短码配对”直接连接。",
        .none
      )
    case "PEER_NOT_FOUND":
      return make(
        code,
        "未找到目标设备",
        "未能找到目标设备，对方可能已离线或更改了网络地址。",
        "请刷新设备列表后重试。",
        .retry
      )

    // Relay
    case "RELAY_DISABLED_BY_POLICY":
      return make(
        code,
        "已关闭加密中继",
        "无法通过局域网直连，且当前设置已关闭加密中继。",
        "前往设置开启加密中继后即可跨网安全传输。",
        .openSettingsNetwork
      )
    case "RELAY_UNREACHABLE", "RELAY_RATE_LIMITED", "RELAY_ROOM_NOT_FOUND", "RELAY_ROOM_FULL",
      "RELAY_ROOM_EXPIRED":
      return make(
        code,
        "中继服务暂时不可用",
        "加密中继服务暂时不可达、已过期或请求过于频繁。",
        "请稍后重试，或切换至同一局域网内直连。",
        .retry
      )
    case "RELAY_PAYLOAD_LIMIT_EXCEEDED":
      return make(
        code,
        "超出中继传输大小限制",
        "本次内容超出加密中继单次传输大小上限。",
        "建议切换至同一局域网直连，或分批发送。",
        .none
      )

    // Trust & Auth
    case "TRUST_KEY_MISMATCH":
      return make(
        code,
        "设备身份密钥已变更",
        "已信任设备的身份密钥发生变更，为防冒充已自动中止连接。",
        "请仔细核对新旧指纹后再决定保持拦截或重新信任。",
        .none
      )
    case "TRUST_PEER_BLOCKED":
      return make(
        code,
        "该设备已被屏蔽",
        "您已屏蔽此设备，当前无法发起传输。",
        "如需恢复联系，请先在设备详情中解除屏蔽。",
        .none
      )
    case "PAIRING_INVALID_PAYLOAD", "PAIRING_CODE_EXPIRED":
      return make(
        code,
        "配对码无效或已过期",
        "该配对码格式不正确或已超过有效期。",
        "请在发起方刷新邀请码后重新扫码或输入。",
        .none
      )
    case "PAIRING_VERIFICATION_FAILED", "PAIRING_REJECTED_BY_USER", "AUTH_HANDSHAKE_FAILED":
      return make(
        code,
        "配对核验未通过",
        "双方验证码核验未通过或对方已取消配对。",
        "请关闭窗口后重新发起配对。",
        .none
      )
    case "WEB_SESSION_TOKEN_INVALID", "TIMEOUT_WEB_SESSION_EXPIRED", "WEB_SESSION_NOT_FOUND":
      return make(
        code,
        "网页会话已失效",
        "当前网页会话链接已失效或已过期。",
        "请创建新的网页会话并重新分享链接。",
        .none
      )
    case "WEB_SESSION_NOT_APPROVED":
      return make(
        code,
        "浏览器接入未获批准",
        "未批准的浏览器连接请求已被拦截。",
        nil,
        .none
      )
    case "RATE_LIMITED":
      return make(
        code,
        "操作过于频繁",
        "请求或验证尝试过于频繁，已被暂时限制。",
        "请稍候片刻后再试。",
        .retry
      )

    // Rejection & Cancellation
    case "TRANSFER_REJECTED_BY_USER":
      return make(
        code,
        "对方拒绝了本次传输",
        "目标设备未接受本次传输请求。",
        "确认对方准备好接收后可重新发送。",
        .none
      )
    case "TRANSFER_REJECTED_BY_POLICY":
      return make(
        code,
        "当前策略不允许此操作",
        "对方当前暂停接收，或本机设置已关闭该功能（例如网页会话总开关）。",
        "请检查接收策略或网页会话设置。",
        .openSettingsNetwork
      )
    case "TRANSFER_CANCELLED_LOCAL":
      return make(code, "已取消传输", "您已取消本次传输。", nil, .none)
    case "TRANSFER_CANCELLED_REMOTE":
      return make(code, "对方已取消传输", "发送方或接收方中止了本次传输。", nil, .none)

    // Storage
    case "STORAGE_PATH_NOT_WRITABLE":
      return make(
        code,
        "接收文件夹不可写",
        "所选接收文件夹不存在或缺少写入权限。",
        "请重新选择一个可写入的文件夹。",
        .openSettingsReceive
      )
    case "STORAGE_INSUFFICIENT_SPACE":
      return make(
        code,
        "磁盘空间不足",
        "目标磁盘剩余空间不足以保存本次传输内容。",
        "请清理磁盘空间或更换保存位置后重试。",
        .openSettingsReceive
      )
    case "STORAGE_ITEM_NOT_FOUND", "STORAGE_IO_ERROR":
      return make(
        code,
        "源文件无法读取",
        "部分源文件已被移动、删除或读取失败。",
        "请移除失效条目或重新选择文件后重试。",
        .none
      )
    case "STORAGE_CONFLICT_SKIPPED":
      return make(code, "已跳过同名文件", "目标位置已存在同名文件，已按设置跳过。", nil, .none)

    // Path, Protocol & Integrity
    case "PATH_TRAVERSAL_REJECTED", "PATH_SYMLINK_REJECTED", "PATH_INVALID_NAME":
      return make(
        code,
        "已拦截不安全文件路径",
        "对端发送了不安全的文件路径或符号链接，系统已自动拦截整批传输。",
        "建议核实发送方来源，无需手动清理残余文件。",
        .none
      )
    case "PROTOCOL_VERSION_UNSUPPORTED", "PROTOCOL_MALFORMED_FRAME", "MANIFEST_LIMIT_EXCEEDED":
      return make(
        code,
        "传输内容或版本不受支持",
        "对端发送的数据格式不受支持，或单批文件数量超出上限。",
        "请更新双方应用版本，或分批发送后重试。",
        .none
      )
    case "INTEGRITY_HASH_MISMATCH", "INTEGRITY_SIZE_MISMATCH":
      return make(
        code,
        "文件完整性校验未通过",
        "传输过程中数据损坏，不完整文件已自动丢弃。",
        "请点击“重新发送”或提醒发送方重传。",
        .retry
      )

    // Timeout
    case "TIMEOUT_OFFER_EXPIRED":
      return make(
        code,
        "传输请求已过期",
        "对方未在有效时间内确认，本次请求已自动过期。",
        "您可以点击“重新发送”再次发起。",
        .retry
      )

    // State & Validation
    case "STALE_OPERATION_REJECTED", "INVALID_STATE_TRANSITION":
      return UserFriendlyError(
        code: code,
        title: "状态已更新",
        message: "该传输或配对请求状态已变更，界面已自动刷新。",
        recoveryHint: nil,
        action: .none,
        isSilentStale: true
      )
    case "TRANSFER_NOT_FOUND":
      return make(code, "未找到该传输记录", "该传输记录可能已被移除。", nil, .none)
    case "INVALID_ARGUMENT":
      return make(
        code,
        "输入内容无效",
        "请检查填写的名称、路径、端口或 PIN 码是否符合要求。",
        nil,
        .none
      )
    case "RUNTIME_INTERRUPTED":
      return make(
        code,
        "服务曾重启，传输已中止",
        "本地传输服务曾重启，未完成的传输已安全中止。",
        "您可以在传输历史中一键重新发送。",
        .retry
      )
    case "RUNTIME_LOCK_BUSY":
      return make(
        code,
        "本地服务正在切换",
        "本地传输服务正在切换或被另一进程占用。",
        "请稍候重试连接。",
        .reconnectRuntime
      )
    case "RUNTIME_IPC_UNAVAILABLE":
      return make(
        code,
        "无法连接本地传输服务",
        "暂时无法连接到正在运行的本地传输服务。",
        "请点击重新连接，或重启本机服务。",
        .reconnectRuntime
      )
    case "RUNTIME_DETACH_UNSUPPORTED":
      return make(
        code,
        "当前模式不支持后台延续",
        "当前临时运行模式不支持在断开后继续后台传输。",
        "请保持窗口打开等待完成，或使用常驻桌面/后台服务。",
        .none
      )
    case "RUNTIME_OWNER_SHUTTING_DOWN":
      return make(
        code,
        "本地传输服务正在停止",
        "当前连接的本地传输服务正在关闭，正在准备恢复连接。",
        nil,
        .reconnectRuntime
      )
    default:
      return make(
        code,
        "操作未能完成",
        "处理该操作时出现异常，请稍后重试。",
        nil,
        .retry
      )
    }
  }

  /// Human-readable adapter status reason string for Settings and Tray banners.
  static func adapterReasonDescription(_ reasonCode: String?, status: AdapterStatus) -> String? {
    if let reasonCode {
      switch reasonCode {
      case "ADAPTER_UNSUPPORTED_ON_HOST":
        return "当前设备硬件或系统不支持此协议互通"
      case "ADAPTER_BLUETOOTH_REQUIRED":
        return "需要开启蓝牙并授予蓝牙权限以发现附近设备"
      case "ADAPTER_WIFI_DIRECT_UNAVAILABLE":
        return "当前无法建立近场无线直连（请检查无线网络是否开启或被占用）"
      case "DISCOVERY_PERMISSION_DENIED":
        return "缺少局域网或附近设备发现权限"
      case "ADAPTER_DISABLED_BY_USER":
        return "已手动停用"
      default:
        return mapCode(reasonCode).message
      }
    }
    switch status {
    case .available: return nil
    case .degraded: return "当前运行受限，请检查系统网络或权限设置"
    case .unsupported: return "当前设备硬件或系统不支持此协议互通"
    case .disabled: return "已手动停用"
    }
  }

  private static func make(
    _ code: String,
    _ title: String,
    _ message: String,
    _ hint: String?,
    _ action: ErrorRecoveryAction
  ) -> UserFriendlyError {
    UserFriendlyError(
      code: code,
      title: title,
      message: message,
      recoveryHint: hint,
      action: action,
      isSilentStale: false
    )
  }
}
