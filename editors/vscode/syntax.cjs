const vscode = require('vscode');

function position(value) {
  return Number.isInteger(value?.line) && value.line >= 0 && value.line <= 0x7fffffff
    && Number.isInteger(value.character) && value.character >= 0 && value.character <= 0x7fffffff;
}

function rangeOf(value) {
  if (!position(value?.start) || !position(value.end)) return undefined;
  const { start, end } = value;
  // Range's constructor silently swaps reversed endpoints.
  if (start.line > end.line || (start.line === end.line && start.character > end.character)) return undefined;
  return new vscode.Range(start.line, start.character, end.line, end.character);
}

function inDocument(document, range) {
  return [range.start, range.end].every(({ line, character }) => {
    if (line >= document.lineCount) return false;
    const text = document.lineAt(line).text;
    return character <= text.length && !(character > 0 && text.codePointAt(character - 1) > 0xffff);
  });
}

function checkedEdits(document, edits) {
  if (!Array.isArray(edits) || !edits.length) return undefined;
  const changes = [];
  for (const edit of edits) {
    const range = rangeOf(edit?.range);
    if (!range || !inDocument(document, range) || typeof edit.newText !== 'string') return undefined;
    changes.push({ range, newText: edit.newText });
  }
  changes.sort((a, b) => a.range.start.compareTo(b.range.start) || a.range.end.compareTo(b.range.end));
  for (let i = 1; i < changes.length; i++) {
    if (changes[i - 1].range.end.isAfter(changes[i].range.start)) return undefined;
  }
  return changes;
}

async function editSyntax(currentSession, direction) {
  const editor = vscode.window.activeTextEditor;
  const session = currentSession();
  if (!session || !editor || editor.selections.length !== 1) return;
  const { document, selection } = editor;
  const { version, uri } = document;
  const currentEditor = () => session === currentSession() && vscode.workspace.isTrusted
    && vscode.window.activeTextEditor === editor && editor.document === document && !document.isClosed
    && document.uri === uri && document.languageId === 'kagari' && ['file', 'untitled'].includes(uri.scheme)
    && editor.selections.length === 1;
  const sameSelection = candidate => candidate.anchor.isEqual(selection.anchor) && candidate.active.isEqual(selection.active);
  const unchanged = () => currentEditor() && document.version === version && sameSelection(editor.selection);
  if (!unchanged()) return;
  const client = await session.ready;
  const operation = direction ? 'moveItem' : 'joinLines';
  // Recovery repeats initialization on the same client instance.
  const handshake = client?.initializeResult;
  const connected = () => client?.isRunning() && client.initializeResult === handshake;
  if (!connected() || !unchanged() || handshake?.capabilities.experimental?.kagari?.[operation] !== true) return;
  const converter = client.code2ProtocolConverter;
  const textDocument = converter.asVersionedTextDocumentIdentifier(document);
  const params = { textDocument, range: converter.asRange(selection) };
  if (direction) params.direction = direction;
  let result;
  try {
    result = await client.sendRequest(`kagari/${operation}`, params);
  } catch (error) {
    if (connected() && unchanged()) throw error;
    return;
  }
  if (!connected() || !unchanged() || result?.textDocument?.uri !== textDocument.uri
    || result.textDocument.version !== version) return;
  const changes = checkedEdits(document, result.edits);
  const next = rangeOf(result.selection);
  if (!changes || (result.selection != null && !next)) return;

  // The edit itself can shift the selection. Don't overwrite a separate cursor
  // gesture while VS Code is committing the transaction.
  let moved = false;
  const listener = next && vscode.window.onDidChangeTextEditorSelection(event => {
    if (event.textEditor !== editor) return;
    // Code may echo the command's input selection after editor.edit starts.
    if (document.version === version && event.kind === vscode.TextEditorSelectionChangeKind.Command
      && event.selections.length === 1 && sameSelection(event.selections[0])) return;
    if (document.version === version || event.kind !== undefined) moved = true;
  });
  try {
    const applied = await editor.edit(builder => {
      for (const { range, newText } of changes) builder.replace(range, newText);
    }, { undoStopBefore: true, undoStopAfter: true });

    if (applied && next && !moved && connected() && currentEditor()
      && document.version === version + 1 && inDocument(document, next)) {
      editor.selection = new vscode.Selection(next.start, next.end);
    }
  } finally {
    listener?.dispose();
  }
}

function registerSyntaxCommands(context, currentSession) {
  context.subscriptions.push(
    vscode.commands.registerCommand('kagari.joinLines', () => editSyntax(currentSession)),
    vscode.commands.registerCommand('kagari.moveItemUp', () => editSyntax(currentSession, 'up')),
    vscode.commands.registerCommand('kagari.moveItemDown', () => editSyntax(currentSession, 'down')));
}

module.exports = { registerSyntaxCommands };
