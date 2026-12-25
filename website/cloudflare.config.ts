import { defineConfig } from 'cf/config'

export default defineConfig({
  worker: {
    name: 'beamspeak-website',
    compatibilityDate: '2026-12-01',
    domains: ['beamspeak.io'],
  },
})
