function createWorkspaceTrustGate(vscode) {
  let promptPending = false
  return function allowWorkspaceExecution() {
    if (vscode.workspace.isTrusted) return true
    if (!promptPending) {
      promptPending = true
      const manage = 'Manage Workspace Trust'
      void Promise.resolve(vscode.window.showInformationMessage(
        'Folio project terminals and code navigation require a trusted workspace.', manage
      )).then(selection => {
        if (selection === manage) return vscode.commands.executeCommand('workbench.trust.manage')
      }).catch(error => {
        void vscode.window.showErrorMessage(`Folio Workspace Trust: ${error.message}`)
      }).finally(() => { promptPending = false })
    }
    return false
  }
}

module.exports = { createWorkspaceTrustGate }
