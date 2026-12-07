import { LocationOnOutlined } from '@mui/icons-material'
import { MenuItem, Select } from '@mui/material'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { EnhancedCard } from '@/components/home/enhanced-card'
import { useVerge } from '@/hooks/use-verge'
import { showNotice } from '@/services/notice-service'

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

const useRegionLabels = () => {
  const { t, i18n } = useTranslation()
  const regionNames = new Intl.DisplayNames([i18n.resolvedLanguage ?? 'en'], {
    type: 'region',
  })
  return {
    name: (region: string) => regionNames.of(region),
    summary: (region: string) =>
      region
        ? regionNames.of(region)
        : t('settings.sections.system.fields.noPreferredRegions'),
  }
}

export const RegionPreferencesEditor = ({
  fullWidth = false,
}: {
  fullWidth?: boolean
}) => {
  const { t } = useTranslation()
  const labels = useRegionLabels()
  const { verge, patchVerge } = useVerge()
  const [savingRegion, setSavingRegion] = useState<string | null>(null)
  const region = savingRegion ?? verge?.preferred_regions?.[0] ?? ''
  return (
    <Select<string>
      size="small"
      fullWidth={fullWidth}
      value={region}
      disabled={savingRegion !== null}
      displayEmpty
      inputProps={{
        'aria-label': t('settings.sections.system.fields.preferredRegions'),
      }}
      sx={fullWidth ? { minWidth: 0 } : { minWidth: 135, maxWidth: '50%' }}
      renderValue={labels.summary}
      onChange={(event) => {
        const next = event.target.value
        setSavingRegion(next)
        void patchVerge({ preferred_regions: next ? [next] : [] })
          .catch((error) => showNotice.error(error))
          .finally(() => setSavingRegion(null))
      }}
    >
      <MenuItem value="">{labels.summary('')}</MenuItem>
      {REGIONS.map((region) => (
        <MenuItem key={region} value={region}>
          {labels.name(region)}
        </MenuItem>
      ))}
    </Select>
  )
}

export const RegionPreferencesCard = () => {
  const { t } = useTranslation()
  return (
    <EnhancedCard
      title={t('settings.sections.system.fields.preferredRegions')}
      icon={<LocationOnOutlined />}
    >
      <RegionPreferencesEditor fullWidth />
    </EnhancedCard>
  )
}
