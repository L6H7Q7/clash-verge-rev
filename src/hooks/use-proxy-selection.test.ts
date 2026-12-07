import { ask } from '@tauri-apps/plugin-dialog'
import { selectNodeForGroup } from 'tauri-plugin-mihomo-api'
import { expect, it, vi } from 'vitest'

import { useProxySelection } from './use-proxy-selection'

const record = vi.hoisted(() => vi.fn())
const config = vi.hoisted(() => ({
  manualProxySelectionDisabled: false,
  patchVerge: vi.fn(),
}))
vi.mock('@tauri-apps/plugin-dialog', () => ({ ask: vi.fn() }))
vi.mock('react', () => ({
  useCallback: (callback: unknown) => callback,
  useRef: (current: unknown) => ({ current }),
}))
vi.mock('@/hooks/use-record-selection', () => ({
  useRecordSelection: () => record,
  useForgetSelection: () => vi.fn(),
}))
vi.mock('@/hooks/use-verge', () => ({
  useVerge: () => ({ verge: {}, ...config }),
}))
vi.mock('tauri-plugin-mihomo-api', () => ({
  selectNodeForGroup: vi.fn(),
  unfixedProxy: vi.fn(),
}))
vi.mock('@/services/cmds', () => ({ syncTrayProxySelection: vi.fn() }))
vi.mock('@/services/notice-service', () => ({ showNotice: { error: vi.fn() } }))
vi.mock('@/services/query-client', () => ({ revalidateQueries: vi.fn() }))

it('applies and records independent group selections while another group is pending', async () => {
  let finishFirst!: () => void
  vi.mocked(selectNodeForGroup)
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finishFirst = resolve
        }),
    )
    .mockResolvedValueOnce(undefined)
  const firstSuccess = vi.fn()
  const secondSuccess = vi.fn()
  const first = useProxySelection({ onSuccess: firstSuccess })
  const second = useProxySelection({ onSuccess: secondSuccess })
  first.changeProxy('Group A', 'Node A')
  second.changeProxy('Group B', 'Node B')
  await vi.waitFor(() =>
    expect(record).toHaveBeenCalledWith('Group B', 'Node B'),
  )
  expect(selectNodeForGroup).toHaveBeenCalledTimes(2)
  expect(firstSuccess).not.toHaveBeenCalled()
  expect(secondSuccess).toHaveBeenCalledOnce()
  finishFirst()
  await vi.waitFor(() =>
    expect(record).toHaveBeenCalledWith('Group A', 'Node A'),
  )
  expect(firstSuccess).toHaveBeenCalledOnce()
})

it('keeps the region and node when the confirmation is cancelled', async () => {
  vi.mocked(selectNodeForGroup).mockClear()
  vi.mocked(ask).mockResolvedValueOnce(false)
  config.manualProxySelectionDisabled = true
  try {
    const selection = useProxySelection()
    selection.changeProxy('Automatic', 'Hong Kong')
    await vi.waitFor(() => expect(ask).toHaveBeenCalled())
    expect(config.patchVerge).not.toHaveBeenCalled()
    expect(selectNodeForGroup).not.toHaveBeenCalled()
  } finally {
    config.manualProxySelectionDisabled = false
  }
})

it('disables the region preference and selects the exact requested node after confirmation', async () => {
  vi.mocked(ask).mockResolvedValueOnce(true)
  config.manualProxySelectionDisabled = true
  try {
    const selection = useProxySelection()
    selection.changeProxy('Automatic', 'Hong Kong')
    await vi.waitFor(() =>
      expect(record).toHaveBeenCalledWith('Automatic', 'Hong Kong'),
    )
    expect(config.patchVerge).toHaveBeenCalledWith({ preferred_regions: [] })
    expect(selectNodeForGroup).toHaveBeenCalledWith('Automatic', 'Hong Kong')
  } finally {
    config.manualProxySelectionDisabled = false
  }
})
