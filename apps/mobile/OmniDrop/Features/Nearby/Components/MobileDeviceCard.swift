import SwiftUI

struct MobileDeviceCard: View {
  let device: DeviceDTO
  let adapterStates: [ProtocolAdapterStateDTO]
  let onSelect: () -> Void
  let onPair: (() -> Void)?

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack(alignment: .top, spacing: 12) {
        ZStack {
          RoundedRectangle(cornerRadius: 12)
            .fill(device.keyMismatch ? MobileTheme.dangerTint : MobileTheme.tint)
            .frame(width: 44, height: 44)
          Image(systemName: device.deviceKind.systemImage)
            .font(.title3.weight(.semibold))
            .foregroundStyle(device.keyMismatch ? MobileTheme.danger : MobileTheme.primaryDeep)
        }

        VStack(alignment: .leading, spacing: 4) {
          HStack(spacing: 6) {
            Text(device.displayName)
              .font(.headline)
              .foregroundStyle(.primary)
              .lineLimit(1)

            if device.supportsOmniDrop {
              if device.keyMismatch {
                MobileBadge(
                  text: "密钥冲突",
                  systemImage: "exclamationmark.shield.fill",
                  foreground: MobileTheme.danger,
                  background: MobileTheme.dangerTint
                )
              } else if device.trustLevel == .trusted {
                MobileBadge(
                  text: "已信任",
                  systemImage: "checkmark.shield.fill",
                  foreground: MobileTheme.primaryDeep,
                  background: MobileTheme.tint
                )
              } else if device.trustLevel == .blocked {
                MobileBadge(
                  text: "已屏蔽",
                  systemImage: "hand.raised.slash.fill",
                  foreground: MobileTheme.danger,
                  background: MobileTheme.dangerTint
                )
              }
            }
          }

          HStack(spacing: 8) {
            Text(device.deviceKind.displayName)
              .font(.caption)
              .foregroundStyle(.secondary)

            ForEach(device.availableChannels, id: \.self) { channel in
              Label(channel.displayName, systemImage: channel.systemImage)
                .font(.caption2)
                .foregroundStyle(.secondary)
            }
          }
        }

        Spacer(minLength: 4)

        Image(systemName: "chevron.right")
          .font(.caption.weight(.semibold))
          .foregroundStyle(.tertiary)
          .padding(.top, 4)
      }

      HStack(spacing: 6) {
        ForEach(device.orderedProtocols, id: \.self) { proto in
          let isPreferred = proto == device.preferredProtocol
          let localAdapter = adapterStates.first(where: { $0.protocolKind == proto })
          let isUnavailable =
            localAdapter != nil
            && (!localAdapter!.enabled || localAdapter!.status == .unsupported
              || !localAdapter!.directionSupport.canSend)

          MobileBadge(
            text: proto.displayName,
            systemImage: isPreferred ? proto.systemImage : nil,
            foreground: isUnavailable
              ? MobileTheme.muted
              : (isPreferred ? .white : MobileTheme.primaryDeep),
            background: isUnavailable
              ? MobileTheme.softSurface
              : (isPreferred ? MobileTheme.primary : MobileTheme.tint)
          )
        }

        Spacer()

        if let onPair,
          device.supportsOmniDrop,
          device.trustLevel == .untrusted,
          !device.keyMismatch
        {
          Button {
            onPair()
          } label: {
            Label("配对", systemImage: "link.badge.plus")
              .font(.caption.weight(.semibold))
          }
          .buttonStyle(.bordered)
          .controlSize(.mini)
          .tint(MobileTheme.primary)
        }
      }
    }
    .padding(14)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
    .contentShape(RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard))
    .onTapGesture {
      onSelect()
    }
  }
}
