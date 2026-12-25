import type { BrowserWindowConstructorOptions, TitleBarOverlayOptions } from 'electron'

export function windowsTitleBarOverlay(appearance: 'light' | 'dark'): TitleBarOverlayOptions {
  return { color: '#00000000', symbolColor: appearance === 'dark' ? '#f1f1ef' : '#3f3a34', height: 40 }
}

export function platformWindowChrome(platform: NodeJS.Platform): BrowserWindowConstructorOptions {
  if (platform === 'darwin') {
    return { frame: true, titleBarStyle: 'hiddenInset', trafficLightPosition: { x: 16, y: 16 } }
  }
  if (platform === 'win32') {
    // Keep the native resize border, system menu and Windows 11 Snap Layouts.
    return { frame: true, titleBarStyle: 'hidden', titleBarOverlay: windowsTitleBarOverlay('dark') }
  }
  return { frame: false }
}
