import {
  Box,
  Button,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  List,
  ListItemButton,
  ListItemText,
  Typography,
} from '@mui/material'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { delayProxyByName } from 'tauri-plugin-mihomo-api'

import { useVerge } from '@/hooks/use-verge'
import { getConnectNodeCandidates } from '@/services/cmds'
import { REGION_ORDER_CODES, regionSortKey } from '@/utils/region'

const CHATGPT_TEST_URL = 'https://api.openai.com/compliance/cookie_requirements'
const PROBE_TIMEOUT = 3000
const PROBE_CONCURRENCY = 8

interface Props {
  open: boolean
  onClose: () => void
  onPick: (node: string) => Promise<void>
}

interface Candidate {
  name: string
  delay: number | null // null = probing, 0 = timeout or failed
}

export const ConnectNodePicker = ({ open, onClose, onPick }: Props) => {
  const { t, i18n } = useTranslation()
  const zh = i18n.resolvedLanguage?.startsWith('zh')
  const { verge } = useVerge()
  const [candidates, setCandidates] = useState<Candidate[]>([])
  const [probing, setProbing] = useState(false)
  const [picking, setPicking] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const sessionRef = useRef(0)

  const regionOrder = useMemo(() => {
    const saved = verge?.region_order ?? []
    return saved.length > 0 ? saved : [...REGION_ORDER_CODES]
  }, [verge?.region_order])

  const probe = useCallback(async (names: string[], session: number) => {
    setProbing(true)
    let next = 0
    const worker = async () => {
      while (next < names.length) {
        const name = names[next++]
        if (sessionRef.current !== session) return
        let delay = 0
        try {
          const result = await delayProxyByName(
            name,
            CHATGPT_TEST_URL,
            PROBE_TIMEOUT,
          )
          delay = result?.delay ?? 0
        } catch {
          delay = 0
        }
        if (sessionRef.current !== session) return
        setCandidates((prev) =>
          prev.map((item) => (item.name === name ? { ...item, delay } : item)),
        )
      }
    }
    await Promise.all(
      Array.from(
        { length: Math.min(PROBE_CONCURRENCY, names.length) },
        () => worker(),
      ),
    )
    if (sessionRef.current === session) setProbing(false)
  }, [])

  const load = useCallback(async () => {
    const session = ++sessionRef.current
    setCandidates([])
    setError(null)
    setPicking(null)
    try {
      const names = await getConnectNodeCandidates()
      if (sessionRef.current !== session) return
      if (!names || names.length === 0) {
        setError(zh ? '没有可选节点，请更新订阅' : 'No nodes to choose from')
        return
      }
      setCandidates(names.map((name) => ({ name, delay: null })))
      void probe(names, session)
    } catch (err) {
      if (sessionRef.current === session)
        setError(err instanceof Error ? err.message : String(err))
    }
  }, [probe, zh])

  useEffect(() => {
    if (open) void load()
    else sessionRef.current++
  }, [open, load])

  const sorted = useMemo(
    () =>
      candidates
        .map((candidate) => ({
          candidate,
          key: regionSortKey(
            regionOrder,
            candidate.name,
            candidate.delay === null ? null : candidate.delay || 65535,
          ),
        }))
        .sort((a, b) => a.key - b.key)
        .map(({ candidate }) => candidate),
    [candidates, regionOrder],
  )

  const handlePick = async (node: string) => {
    if (picking) return
    setPicking(node)
    setError(null)
    try {
      await onPick(node)
      onClose()
    } catch (err) {
      setPicking(null)
      setError(
        (zh ? '连接失败，请重新选择节点：' : 'Connection failed, pick again: ') +
          (err instanceof Error ? err.message : String(err)),
      )
    }
  }

  return (
    <Dialog open={open} onClose={onClose} maxWidth="xs" fullWidth>
      <DialogTitle>
        {zh ? '选择节点' : 'Choose a node'}
        {probing && (
          <CircularProgress size={14} sx={{ ml: 1, verticalAlign: 'middle' }} />
        )}
      </DialogTitle>
      <DialogContent dividers sx={{ p: 0 }}>
        {error && (
          <Typography color="error" variant="body2" sx={{ p: 2 }}>
            {error}
          </Typography>
        )}
        {sorted.length === 0 && !error && (
          <Box sx={{ display: 'flex', justifyContent: 'center', p: 3 }}>
            <CircularProgress size={24} />
          </Box>
        )}
        <List dense>
          {sorted.map((candidate) => (
            <ListItemButton
              key={candidate.name}
              disabled={picking !== null}
              onClick={() => void handlePick(candidate.name)}
            >
              <ListItemText
                primary={candidate.name}
                secondary={
                  candidate.delay === null
                    ? zh
                      ? '测速中…'
                      : 'Testing…'
                    : candidate.delay > 0
                      ? `${candidate.delay} ms`
                      : zh
                        ? '超时或不可用'
                        : 'Timeout'
                }
              />
              {picking === candidate.name && <CircularProgress size={16} />}
            </ListItemButton>
          ))}
        </List>
      </DialogContent>
      <DialogActions>
        <Button
          size="small"
          disabled={probing || picking !== null}
          onClick={() => void load()}
        >
          {zh ? '重新测速' : 'Retest'}
        </Button>
        <Button size="small" onClick={onClose}>
          {t('shared.actions.cancel', zh ? '取消' : 'Cancel')}
        </Button>
      </DialogActions>
    </Dialog>
  )
}
