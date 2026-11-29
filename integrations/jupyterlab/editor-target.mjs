const identifier = /^[0-9a-f]{32}$/;

function selectionOffsets(doc, ranges = doc.listSelections()) {
  if (ranges.length !== 1) return null;
  return [
    doc.indexFromPos(ranges[0].anchor),
    doc.indexFromPos(ranges[0].head),
  ];
}

function sameSelection(expected, actual) {
  return actual !== null && actual[0] === expected[0] && actual[1] === expected[1];
}

// The caller supplies a grant from an authenticated host binding and a
// qualified IME source. Browser focus and composition events can only revoke.
export function captureEditorTarget(widget, grant) {
  const {session, deadline, signal, authorized, imeState} = grant ?? {};
  if (typeof session !== "string" || !identifier.test(session) ||
      !Number.isFinite(deadline) || deadline - performance.now() > 0x7fffffff ||
      !(signal instanceof AbortSignal) || typeof authorized !== "function" ||
      typeof imeState !== "function") return null;

  const view = widget?.content?.editor;
  const cm = view?.editor;
  const context = widget?.context;
  const path = context?.path;
  if (typeof path !== "string" || !/\.txt$/i.test(path) || typeof cm?.getDoc !== "function") {
    return null;
  }
  const doc = cm.getDoc();
  const modelOwner = view.model;
  const model = modelOwner.sharedModel;
  const undo = model?.undoManager;
  if (typeof undo?.stopCapturing !== "function") return null;

  const wrapper = cm.getWrapperElement();
  const page = wrapper.ownerDocument;
  const originalSelection = selectionOffsets(doc);
  let revoked = false;
  let timer;
  let attempt;

  function ready(phase) {
    try {
      if (authorized(phase) !== true || imeState() !== "idle") return false;
    } catch {
      return false;
    }
    if (revoked || signal.aborted || performance.now() >= deadline ||
        widget.isDisposed || view.isDisposed || context.path !== path ||
        cm.getDoc() !== doc || modelOwner.sharedModel !== model ||
        !page.hasFocus() || !view.hasFocus() || cm.getOption("readOnly") ||
        !sameSelection(originalSelection, selectionOffsets(doc))) return false;
    return true;
  }

  if (!originalSelection || !ready("capture")) return null;

  function changedSelection(_, change) {
    if (!sameSelection(originalSelection, selectionOffsets(doc, change.ranges))) revoke();
  }
  function otherFocus(event) {
    if (!wrapper.contains(event.target)) revoke();
  }
  function compositionTransition(event) {
    if (wrapper.contains(event.target)) revoke();
  }
  function changedModel(_, change) {
    if (change.sourceChange?.length) revoke();
  }
  function revoke() {
    revoked = true;
  }
  function dispose() {
    revoke();
    if (timer === undefined) return;
    clearTimeout(timer);
    timer = undefined;
    doc.off("beforeChange", revoke);
    doc.off("beforeSelectionChange", changedSelection);
    cm.off("swapDoc", revoke);
    model.changed.disconnect(changedModel);
    modelOwner.sharedModelSwitched.disconnect(revoke);
    context.pathChanged.disconnect(revoke);
    widget.disposed.disconnect(dispose);
    page.removeEventListener("focusin", otherFocus, true);
    page.removeEventListener("compositionstart", compositionTransition, true);
    page.removeEventListener("compositionend", compositionTransition, true);
    signal.removeEventListener("abort", dispose);
  }

  doc.on("beforeChange", revoke);
  doc.on("beforeSelectionChange", changedSelection);
  cm.on("swapDoc", revoke);
  model.changed.connect(changedModel);
  modelOwner.sharedModelSwitched.connect(revoke);
  context.pathChanged.connect(revoke);
  widget.disposed.connect(dispose);
  page.addEventListener("focusin", otherFocus, true);
  page.addEventListener("compositionstart", compositionTransition, true);
  page.addEventListener("compositionend", compositionTransition, true);
  signal.addEventListener("abort", dispose, {once: true});
  timer = setTimeout(dispose, Math.max(0, deadline - performance.now()));

  function reply(operation_id, result) {
    return Object.freeze({operation_id, result});
  }
  function readResult(operationId) {
    if (!attempt || attempt.operationId !== operationId) return null;
    return reply(operationId, attempt.result ?? "unknown");
  }
  function commit(request) {
    const {operation_id, text} = request ?? {};
    if (typeof operation_id !== "string" || !identifier.test(operation_id)) return null;
    if (request.session !== session) return reply(operation_id, "refused");
    if (attempt) return readResult(operation_id) ?? reply(operation_id, "refused");
    attempt = {operationId: operation_id, result: null};
    try {
      attempt.result = replaceSelection(text);
    } catch {
      attempt.result ??= "refused";
    } finally {
      dispose();
    }
    return readResult(operation_id);
  }
  function replaceSelection(text) {
    if (typeof text !== "string" || text.length === 0 || /[\r\0]/.test(text) ||
        !ready("commit")) return "refused";
    const from = Math.min(...originalSelection);
    const to = Math.max(...originalSelection);
    const before = doc.getValue();
    if (model.getSource() !== before || before.slice(from, to) === text) return "refused";
    const expected = before.slice(0, from) + text + before.slice(to);
    const end = from + text.length;
    undo.stopCapturing();
    try {
      cm.operation(() => {
        if (!ready("commit")) return;
        attempt.result = "unknown";
        doc.replaceRange(text, doc.posFromIndex(from), doc.posFromIndex(to), "+input");
        if (doc.getValue() === expected) doc.setCursor(doc.posFromIndex(end));
      });
    } finally {
      undo.stopCapturing();
    }
    if (attempt.result === null) return "refused";
    return doc.getValue() === expected && model.getSource() === expected &&
      sameSelection([end, end], selectionOffsets(doc))
      ? "committed" : "unknown";
  }
  return Object.freeze({verifyReturn: () => ready("return"), commit, readResult, dispose});
}
