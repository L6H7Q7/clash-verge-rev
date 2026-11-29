import { Checkbox, ListItemText, MenuItem, Select } from '@mui/material'
import React, { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { DialogRef, Switch, TooltipIcon } from '@/components/base'
import ProxyControlSwitches from '@/components/shared/proxy-control-switches'
import { useVerge } from '@/hooks/use-verge'
import getSystem from '@/utils/get-system'

import { GuardState } from './mods/guard-state'
import { SettingList, SettingItem } from './mods/setting-comp'
import { SysproxyViewer } from './mods/sysproxy-viewer'
import { TunViewer } from './mods/tun-viewer'

const OS = getSystem()
const REGIONS = [
  'HK',
  'TW',
  'JP',
  'SG',
  'US',
  'KR',
  'GB',
  'DE',
  'FR',
  'NL',
  'TH',
]

interface Props {
  onError?: (err: Error) => void
}

const SettingSystem = ({ onError }: Props) => {
  const { t, i18n } = useTranslation()
  const regionNames = new Intl.DisplayNames([i18n.resolvedLanguage ?? 'en'], {
    type: 'region',
  })

  const { verge, mutateVerge, patchVerge } = useVerge()

  const {
    enable_auto_launch,
    enable_silent_start,
    update_profile_before_connect,
    preferred_regions,
  } = verge ?? {}

  const [savingRegions, setSavingRegions] = useState<string[] | null>(null)
  const visibleRegions = savingRegions ?? preferred_regions ?? []
  const sysproxyRef = useRef<DialogRef>(null)
  const tunRef = useRef<DialogRef>(null)

  const onSwitchFormat = (
    _e: React.ChangeEvent<HTMLInputElement>,
    value: boolean,
  ) => value
  const onChangeData = (patch: Partial<IVergeConfig>) => {
    mutateVerge({ ...verge, ...patch }, false)
  }

  return (
    <SettingList title={t('settings.sections.system.title')}>
      <SysproxyViewer ref={sysproxyRef} />
      <TunViewer ref={tunRef} />

      <ProxyControlSwitches
        label={t('settings.sections.system.toggles.tunMode')}
        onError={onError}
      />

      <ProxyControlSwitches
        label={t('settings.sections.system.toggles.systemProxy')}
        onError={onError}
      />

      <SettingItem label={t('settings.sections.system.fields.autoLaunch')}>
        <GuardState
          value={enable_auto_launch ?? false}
          valueProps="checked"
          onCatch={onError}
          onFormat={onSwitchFormat}
          onChange={(e) => {
            onChangeData({ enable_auto_launch: e })
          }}
          onGuard={async (e) => {
            try {
              // 先触发UI更新立即看到反馈
              onChangeData({ enable_auto_launch: e })
              await patchVerge({ enable_auto_launch: e })
              return Promise.resolve()
            } catch (error) {
              // 如果出错，恢复原始状态
              onChangeData({ enable_auto_launch: !e })
              return Promise.reject(error)
            }
          }}
        >
          <Switch edge="end" />
        </GuardState>
      </SettingItem>

      {OS === 'windows' && (
        <SettingItem
          label={t(
            'settings.sections.system.fields.updateProfileBeforeConnect',
          )}
          extra={
            <TooltipIcon
              title={t(
                'settings.sections.system.tooltips.updateProfileBeforeConnect',
              )}
              sx={{ opacity: '0.7' }}
            />
          }
        >
          <GuardState
            value={update_profile_before_connect ?? false}
            valueProps="checked"
            onCatch={onError}
            onFormat={onSwitchFormat}
            onGuard={(e) => patchVerge({ update_profile_before_connect: e })}
          >
            <Switch edge="end" />
          </GuardState>
        </SettingItem>
      )}

      {OS === 'windows' && (
        <SettingItem
          label={t('settings.sections.system.fields.preferredRegions')}
          secondary={t('settings.sections.system.tooltips.preferredRegions')}
        >
          <Select<string[]>
            multiple
            size="small"
            value={visibleRegions}
            disabled={savingRegions !== null}
            displayEmpty
            inputProps={{
              'aria-label': t(
                'settings.sections.system.fields.preferredRegions',
              ),
            }}
            sx={{ minWidth: 135, maxWidth: '50%' }}
            renderValue={(regions) =>
              regions.length
                ? regions
                    .map(
                      (region, index) =>
                        `${index + 1} ${regionNames.of(region)}`,
                    )
                    .join(', ')
                : t('settings.sections.system.fields.noPreferredRegions')
            }
            onChange={(event) => {
              const regions = event.target.value
              if (typeof regions === 'string') return
              setSavingRegions(regions)
              void patchVerge({ preferred_regions: regions })
                .catch((error) =>
                  onError?.(
                    error instanceof Error ? error : new Error(String(error)),
                  ),
                )
                .finally(() => setSavingRegions(null))
            }}
          >
            {REGIONS.map((region) => (
              <MenuItem key={region} value={region}>
                <Checkbox checked={visibleRegions.includes(region)} />
                <ListItemText primary={regionNames.of(region)} />
              </MenuItem>
            ))}
          </Select>
        </SettingItem>
      )}

      <SettingItem
        label={t('settings.sections.system.fields.silentStart')}
        extra={
          <TooltipIcon
            title={t('settings.sections.system.tooltips.silentStart')}
            sx={{ opacity: '0.7' }}
          />
        }
      >
        <GuardState
          value={enable_silent_start ?? false}
          valueProps="checked"
          onCatch={onError}
          onFormat={onSwitchFormat}
          onChange={(e) => onChangeData({ enable_silent_start: e })}
          onGuard={(e) => patchVerge({ enable_silent_start: e })}
        >
          <Switch edge="end" />
        </GuardState>
      </SettingItem>
    </SettingList>
  )
}

export default SettingSystem
