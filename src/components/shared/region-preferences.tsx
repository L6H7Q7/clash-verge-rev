import {
  ArrowDownwardRounded,
  ArrowUpwardRounded,
  ChevronRightRounded,
  DragIndicatorRounded,
  LocationOnOutlined,
} from '@mui/icons-material'
import {
  Box,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  IconButton,
  Switch,
  Typography,
} from '@mui/material'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { EnhancedCard } from '@/components/home/enhanced-card'
import { useRegionLabels } from '@/hooks/use-region-labels'
import { useVerge } from '@/hooks/use-verge'
import { showNotice } from '@/services/notice-service'
import { isRegionCode, REGION_ORDER_CODES, type RegionCode } from '@/utils/region'

/** Second-level page: one preferred region and the order of the region list, like Android. */
export const RegionSettingsDialog = ({
  open,
  onClose,
}: {
  open: boolean
  onClose: () => void
}) => {
  const { t } = useTranslation()
  const { verge, patchVerge } = useVerge()
  const labels = useRegionLabels()
  const [dragging, setDragging] = useState<number | null>(null)

  const selected = verge?.preferred_regions?.[0] ?? ''
  const saved = (verge?.region_order ?? []).filter(isRegionCode)
  const order = [...new Set<RegionCode>([...saved, ...REGION_ORDER_CODES])]

  const patch = (value: Partial<IVergeConfig>) => {
    void patchVerge(value).catch((error) => showNotice.error(error))
  }

  const toggle = (code: RegionCode) =>
    patch({ preferred_regions: selected === code ? [] : [code] })

  const move = (from: number, to: number) => {
    if (from === to || to < 0 || to >= order.length) return
    const next = order.slice()
    const [moved] = next.splice(from, 1)
    next.splice(to, 0, moved)
    patch({ region_order: next })
  }

  return (
    <Dialog open={open} onClose={onClose} maxWidth="xs" fullWidth>
      <DialogTitle>
        {t('settings.sections.system.fields.preferredRegions')}
      </DialogTitle>
      <DialogContent dividers>
        <Typography
          variant="caption"
          color="text.secondary"
          sx={{ display: 'block', mb: 1 }}
        >
          {t('settings.sections.system.tooltips.regionOrder')}
        </Typography>
        {order.map((code, index) => (
          <Box
            key={code}
            draggable
            onDragStart={() => setDragging(index)}
            onDragOver={(event) => event.preventDefault()}
            onDrop={(event) => {
              event.preventDefault()
              if (dragging !== null) move(dragging, index)
              setDragging(null)
            }}
            onDragEnd={() => setDragging(null)}
            sx={{
              display: 'flex',
              alignItems: 'center',
              gap: 1,
              px: 0.5,
              borderRadius: 1,
              cursor: 'grab',
              '&:hover': { bgcolor: 'action.hover' },
              opacity: dragging === index ? 0.5 : 1,
            }}
          >
            <DragIndicatorRounded fontSize="small" sx={{ opacity: 0.5 }} />
            <Typography variant="body2" sx={{ flex: 1 }}>
              {labels.name(code)}
            </Typography>
            <IconButton
              size="small"
              disabled={index === 0}
              onClick={() => move(index, index - 1)}
            >
              <ArrowUpwardRounded fontSize="small" />
            </IconButton>
            <IconButton
              size="small"
              disabled={index === order.length - 1}
              onClick={() => move(index, index + 1)}
            >
              <ArrowDownwardRounded fontSize="small" />
            </IconButton>
            <Switch
              size="small"
              checked={selected === code}
              onChange={() => toggle(code)}
            />
          </Box>
        ))}
        <Box sx={{ display: 'flex', justifyContent: 'flex-end', mt: 0.5 }}>
          <Button
            size="small"
            onClick={() => patch({ region_order: [...REGION_ORDER_CODES] })}
            disabled={saved.length === 0}
          >
            {t('settings.sections.system.fields.regionOrderReset')}
          </Button>
        </Box>
      </DialogContent>
      <DialogActions>
        <Button size="small" onClick={onClose}>
          {t('shared.actions.close')}
        </Button>
      </DialogActions>
    </Dialog>
  )
}

export const RegionPreferencesCard = () => {
  const { t } = useTranslation()
  const { verge } = useVerge()
  const labels = useRegionLabels()
  const [open, setOpen] = useState(false)
  const region = verge?.preferred_regions?.[0] ?? ''
  return (
    <>
      <EnhancedCard
        title={t('settings.sections.system.fields.preferredRegions')}
        icon={<LocationOnOutlined />}
      >
        <Button
          fullWidth
          endIcon={<ChevronRightRounded />}
          onClick={() => setOpen(true)}
          sx={{ justifyContent: 'space-between' }}
        >
          {labels.summary(region)}
        </Button>
      </EnhancedCard>
      <RegionSettingsDialog open={open} onClose={() => setOpen(false)} />
    </>
  )
}
