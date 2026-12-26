import React from 'react'
import ReactDOM from 'react-dom/client'
import { QueryClientProvider } from '@tanstack/react-query'
import { queryClient } from './queries/client'
import Root from './Root'
import ChunkErrorBoundary from './ChunkErrorBoundary'
import { installChunkRecovery } from './chunkRecovery'
import ThemeProvider from './ThemeProvider'
import '@fontsource-variable/manrope'
import '@fontsource-variable/jetbrains-mono'
// Inter with its optical-size axis: the face of the new interface (src/next).
import '@fontsource-variable/inter/opsz.css'
// Fraunces: the Editorial serif (all axes: opsz, SOFT). Fetched only when a style uses it.
import '@fontsource-variable/fraunces/full.css'
import './theme.css'
import { installThemeVars } from './themeVars'
import { installModalFocusReturn } from './modalFocus'
import { installControlTitles } from './kit/controlTitles'
import { installCutTitles } from './kit/cutTitles'
import { installHiddenTextNet } from './hiddenTextNet'
import { installDecorativeIcons } from './decorativeIcons'
import { installProxyReach } from './proxyReach'

installChunkRecovery()
installThemeVars()
installModalFocusReturn()
installControlTitles()
installCutTitles()
installHiddenTextNet()
installDecorativeIcons()
installProxyReach()

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <QueryClientProvider client={queryClient}>
      <ThemeProvider>
        <ChunkErrorBoundary>
          <Root />
        </ChunkErrorBoundary>
      </ThemeProvider>
    </QueryClientProvider>
  </React.StrictMode>,
)
