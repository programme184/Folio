/** Native desktop keeps its existing modal; sandboxed hosts provide a host dialog. */
export function hostConfirmation(): ((message: string) => Promise<boolean>) | undefined {
  const native = window.agentsDock.native
  // Transport proxies can return an unsupported-action stub for unknown keys.
  return native && Object.hasOwn(native, 'confirm') ? native.confirm : undefined
}

export function confirmAction(message: string): boolean | Promise<boolean> {
  const confirm = hostConfirmation()
  return confirm ? confirm(message) : window.confirm(message)
}
