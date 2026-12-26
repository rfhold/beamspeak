import { cloudflare } from '@cloudflare/vite-plugin'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [cloudflare()],
  build: {
    rolldownOptions: {
      input: ['index.html', 'privacy.html', 'support.html', 'terms.html'],
    },
  },
})
