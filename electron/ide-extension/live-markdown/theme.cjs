const fs = require('node:fs')
const vscode = require('vscode')

exports.syncTheme = async context => {
  const path = process.env.FOLIO_IDE_THEME_FILE
  if (!path) return
  const configuration = () => vscode.workspace.getConfiguration('workbench')
  const current = () => configuration().inspect('colorTheme')?.globalValue
  if (!process.env.FOLIO_IDE_BRIDGE_ADDRESS) try {
    const saved = fs.readFileSync(path, 'utf8').trim()
    if (saved && saved.length <= 256 && saved !== current()) {
      await configuration().update('colorTheme', saved, vscode.ConfigurationTarget.Global)
    }
  } catch (error) {
    if (error.code !== 'ENOENT') console.warn('Could not restore Folio theme', error)
  }
  // Persist committed user preferences only, never picker previews or workspace overrides.
  let previous = current()
  context.subscriptions.push(vscode.workspace.onDidChangeConfiguration(event => {
    if (!event.affectsConfiguration('workbench.colorTheme')) return
    const selected = current()
    if (selected === previous) return
    const temp = path + '.' + process.pid
    try {
      fs.writeFileSync(temp, selected || 'One Dark Pro', { mode: 0o600 })
      fs.renameSync(temp, path)
      previous = selected
    } catch (error) {
      vscode.window.showWarningMessage('Folio could not save the IDE theme. ' + error.message)
    }
  }))
}
