import SwiftUI

enum TrustFilter: String, CaseIterable, Identifiable {
  case all
  case trusted
  case blocked

  var id: String { rawValue }

  var title: String {
    switch self {
    case .all: return "全部"
    case .trusted: return "已信任"
    case .blocked: return "已屏蔽"
    }
  }
}

struct TrustDevicesView: View {
  @ObservedObject var store: MobileRuntimeStore

  @State private var filter: TrustFilter = .all
  @State private var showPairingSheet = false
  @State private var pairingMode: PairingSheetMode = .invite
  @State private var inspectedRecord: TrustRecordDTO?
  @State private var recordPendingBlock: TrustRecordDTO?
  @State private var recordPendingRemove: TrustRecordDTO?

  private var filteredRecords: [TrustRecordDTO] {
    switch filter {
    case .all:
      return store.trustRecords
    case .trusted:
      return store.trustRecords.filter { $0.trustLevel == .trusted }
    case .blocked:
      return store.trustRecords.filter { $0.trustLevel == .blocked }
    }
  }

  var body: some View {
    NavigationStack {
      List {
        Section {
          Picker("筛选", selection: $filter) {
            ForEach(TrustFilter.allCases) { item in
              Text(item.title).tag(item)
            }
          }
          .pickerStyle(.segmented)
          .listRowBackground(Color.clear)
          .listRowInsets(EdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0))
        }

        Section {
          if filteredRecords.isEmpty {
            VStack(spacing: 10) {
              Image(systemName: "checkmark.shield")
                .font(.system(size: 36))
                .foregroundStyle(MobileTheme.primary)
              Text(filter == .all ? "尚未配对任何 OmniDrop 设备" : "此分类下暂无设备")
                .font(.headline)
              Text("通过扫码或短配对码完成 OmniDrop 配对后，系统会钉扎对方公钥指纹用于端到端安全验证。")
                .font(.caption)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)

              Button {
                pairingMode = .invite
                showPairingSheet = true
              } label: {
                Label("发起配对邀请", systemImage: "qrcode")
                  .font(.subheadline.weight(.semibold))
              }
              .buttonStyle(.borderedProminent)
              .tint(MobileTheme.primary)
              .padding(.top, 4)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 24)
            .listRowBackground(Color.clear)
          } else {
            ForEach(filteredRecords) { record in
              trustRecordRow(record)
            }
          }
        } header: {
          Text("已记录的 OmniDrop 设备")
        } footer: {
          Text("长期信任与公钥钉扎仅适用于 OmniDrop 协议设备；第三方互通协议设备与临时网页访客不会加入此列表。")
        }
      }
      .navigationTitle("设备与信任")
      .toolbar {
        ToolbarItemGroup(placement: .primaryAction) {
          Button {
            pairingMode = .invite
            showPairingSheet = true
          } label: {
            Label("配对新设备", systemImage: "plus.circle")
          }
        }
      }
      .refreshable {
        await store.reloadTrustRecords()
      }
      .sheet(isPresented: $showPairingSheet) {
        PairingQRSheet(store: store, initialMode: pairingMode)
      }
      .sheet(item: $inspectedRecord) { record in
        TrustRecordDetailSheet(
          store: store,
          record: record,
          onRequestBlock: { rec in
            inspectedRecord = nil
            recordPendingBlock = rec
          },
          onRequestRemove: { rec in
            inspectedRecord = nil
            recordPendingRemove = rec
          }
        )
      }
      .alert("确认屏蔽此设备？", isPresented: blockAlertBinding) {
        Button("取消", role: .cancel) { recordPendingBlock = nil }
        Button("屏蔽", role: .destructive) {
          if let record = recordPendingBlock {
            recordPendingBlock = nil
            Task {
              _ = await store.setTrustLevel(
                deviceId: record.deviceId,
                level: .blocked,
                displayName: record.displayNameSnapshot,
                deviceKind: record.deviceKind
              )
            }
          }
        }
      } message: {
        Text("将立即中断与 \(recordPendingBlock?.displayNameSnapshot ?? "该设备") 进行中的传输并静默拒收其后续请求。")
      }
      .alert("确认移除信任记录？", isPresented: removeAlertBinding) {
        Button("取消", role: .cancel) { recordPendingRemove = nil }
        Button("移除", role: .destructive) {
          if let record = recordPendingRemove {
            recordPendingRemove = nil
            Task { await store.removeTrustRecord(deviceId: record.deviceId) }
          }
        }
      } message: {
        Text("移除后将清除 \(recordPendingRemove?.displayNameSnapshot ?? "该设备") 的公钥钉扎记录，下次需要重新配对才能信任。")
      }
    }
  }

  private var blockAlertBinding: Binding<Bool> {
    Binding(
      get: { recordPendingBlock != nil },
      set: { if !$0 { recordPendingBlock = nil } }
    )
  }

  private var removeAlertBinding: Binding<Bool> {
    Binding(
      get: { recordPendingRemove != nil },
      set: { if !$0 { recordPendingRemove = nil } }
    )
  }

  private func trustRecordRow(_ record: TrustRecordDTO) -> some View {
    Button {
      inspectedRecord = record
    } label: {
      HStack(spacing: 12) {
        Image(systemName: record.deviceKind.systemImage)
          .font(.title3)
          .foregroundStyle(badgeForeground(record.trustLevel))
          .frame(width: 40, height: 40)
          .background(badgeBackground(record.trustLevel), in: RoundedRectangle(cornerRadius: 10))

        VStack(alignment: .leading, spacing: 4) {
          HStack(spacing: 6) {
            Text(record.displayNameSnapshot)
              .font(.headline)
              .foregroundStyle(.primary)
            MobileBadge(
              text: record.trustLevel.displayName,
              foreground: badgeForeground(record.trustLevel),
              background: badgeBackground(record.trustLevel)
            )
          }

          if let fp = record.keyFingerprint, !fp.isEmpty {
            Text(fp)
              .font(.caption2.monospaced())
              .foregroundStyle(.secondary)
              .lineLimit(1)
              .truncationMode(.middle)
          } else {
            Text("尚未完成公钥钉扎")
              .font(.caption2)
              .foregroundStyle(.secondary)
          }
        }

        Spacer()

        Image(systemName: "chevron.right")
          .font(.caption)
          .foregroundStyle(.tertiary)
      }
      .padding(.vertical, 4)
    }
    .buttonStyle(.plain)
    .swipeActions(edge: .trailing) {
      Button(role: .destructive) {
        recordPendingRemove = record
      } label: {
        Label("移除", systemImage: "trash")
      }
    }
  }

  private func badgeForeground(_ level: TrustLevel) -> Color {
    switch level {
    case .trusted: return MobileTheme.primaryDeep
    case .untrusted: return MobileTheme.muted
    case .blocked: return MobileTheme.danger
    }
  }

  private func badgeBackground(_ level: TrustLevel) -> Color {
    switch level {
    case .trusted: return MobileTheme.tint
    case .untrusted: return MobileTheme.softSurface
    case .blocked: return MobileTheme.dangerTint
    }
  }
}

private struct TrustRecordDetailSheet: View {
  @ObservedObject var store: MobileRuntimeStore
  let record: TrustRecordDTO
  let onRequestBlock: (TrustRecordDTO) -> Void
  let onRequestRemove: (TrustRecordDTO) -> Void
  @Environment(\.dismiss) private var dismiss

  var body: some View {
    NavigationStack {
      Form {
        Section("设备信息") {
          LabeledContent("名称", value: record.displayNameSnapshot)
          LabeledContent("类型", value: record.deviceKind.displayName)
          LabeledContent("信任状态", value: record.trustLevel.displayName)
          if let lastVerified = record.lastVerifiedAt {
            LabeledContent("最近验证", value: MobileFormatters.shortTimestamp(lastVerified))
          }
        }

        Section("身份指纹") {
          if let fp = record.keyFingerprint, !fp.isEmpty {
            Text(fp)
              .font(.footnote.monospaced())
              .textSelection(.enabled)
            Button {
              PlatformClipboard.copy(fp)
              store.showToast(title: "已复制设备指纹")
            } label: {
              Label("复制指纹", systemImage: "doc.on.doc")
            }
          } else {
            Text("该记录没有已钉扎公钥指纹。")
              .font(.footnote)
              .foregroundStyle(.secondary)
          }
        }

        Section("信任操作") {
          if record.trustLevel == .blocked {
            if record.pinnedPublicKey != nil {
              Button("解除屏蔽并恢复信任") {
                Task {
                  _ = await store.setTrustLevel(deviceId: record.deviceId, level: .trusted)
                  dismiss()
                }
              }
              .foregroundStyle(MobileTheme.primaryDeep)
            }
            Button("解除屏蔽（设为未信任）") {
              Task {
                _ = await store.setTrustLevel(deviceId: record.deviceId, level: .untrusted)
                dismiss()
              }
            }
          } else if record.trustLevel == .trusted {
            Button("取消自动信任（保留钉扎）") {
              Task {
                _ = await store.setTrustLevel(deviceId: record.deviceId, level: .untrusted)
                dismiss()
              }
            }
            Button("屏蔽此设备", role: .destructive) {
              onRequestBlock(record)
            }
          } else {
            if record.pinnedPublicKey != nil {
              Button("恢复为已信任设备") {
                Task {
                  _ = await store.setTrustLevel(deviceId: record.deviceId, level: .trusted)
                  dismiss()
                }
              }
              .foregroundStyle(MobileTheme.primaryDeep)
            }
            Button("屏蔽此设备", role: .destructive) {
              onRequestBlock(record)
            }
          }

          Button("彻底移除信任记录", role: .destructive) {
            onRequestRemove(record)
          }
        }
      }
      .navigationTitle("信任详情")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("关闭") { dismiss() }
        }
      }
    }
  }
}
