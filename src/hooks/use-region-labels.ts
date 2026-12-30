import { useTranslation } from 'react-i18next'

export const useRegionLabels = () => {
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
