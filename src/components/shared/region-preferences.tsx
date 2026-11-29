import { ChevronRightRounded } from '@mui/icons-material'
import {
  Button,
  Checkbox,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  ListItemButton,
  ListItemText,
  MenuItem,
  Select,
} from '@mui/material'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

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
    summary: (regions: string[]) =>
      regions.length
        ? regions
            .map((region, index) => `${index + 1} ${regionNames.of(region)}`)
            .join(i18n.resolvedLanguage?.startsWith('zh') ? '、' : ', ')
        : t('settings.sections.system.fields.noPreferredRegions'),
  }
}

export const RegionPreferencesEditor = () => {
  const { t } = useTranslation()
  const labels = useRegionLabels()
  const { verge, patchVerge } = useVerge()
  const [savingRegions, setSavingRegions] = useState<string[] | null>(null)
  const visibleRegions = savingRegions ?? verge?.preferred_regions ?? []
  return (
    <Select<string[]>
      multiple
      size="small"
      value={visibleRegions}
      disabled={savingRegions !== null}
      displayEmpty
      inputProps={{
        'aria-label': t('settings.sections.system.fields.preferredRegions'),
      }}
      sx={{ minWidth: 135, maxWidth: '50%' }}
      renderValue={labels.summary}
      onChange={(event) => {
        const regions = event.target.value
        if (typeof regions === 'string') return
        setSavingRegions(regions)
        void patchVerge({ preferred_regions: regions })
          .catch((error) => showNotice.error(error))
          .finally(() => setSavingRegions(null))
      }}
    >
      {REGIONS.map((region) => (
        <MenuItem key={region} value={region}>
          <Checkbox checked={visibleRegions.includes(region)} />
          <ListItemText primary={labels.name(region)} />
        </MenuItem>
      ))}
    </Select>
  )
}

export const RegionPreferencesEntry = () => {
  const { t } = useTranslation()
  const { verge } = useVerge()
  const labels = useRegionLabels()
  const [open, setOpen] = useState(false)
  const title = t('settings.sections.system.fields.preferredRegions')
  return (
    <>
      <ListItemButton onClick={() => setOpen(true)}>
        <ListItemText
          primary={title}
          secondary={labels.summary(verge?.preferred_regions ?? [])}
        />
        <ChevronRightRounded />
      </ListItemButton>
      <Dialog
        open={open}
        onClose={() => setOpen(false)}
        maxWidth="xs"
        fullWidth
      >
        <DialogTitle>{title}</DialogTitle>
        <DialogContent>
          <RegionPreferencesEditor />
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setOpen(false)}>
            {t('shared.actions.close')}
          </Button>
        </DialogActions>
      </Dialog>
    </>
  )
}
