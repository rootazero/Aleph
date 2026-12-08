// All product-dependent accessibility names live here. Keep baseline names fixed.
module.exports = {
  baseline: {
    traceInput: 'Trace task ID', loadReplay: 'Load replay',
    subagent: task => `Show subagent details · ${task}`,
    transcript: null, back: null, history: null, traceRow: null,
  },
  final: {
    traceInput: 'Trace task ID', loadReplay: 'Load replay',
    subagent: task => `Show subagent details · ${task}`,
    transcript: 'Open transcript', back: 'Back to trace',
    history: 'Browse trace history', historyOlder: 'Load older traces', directoryReplay: 'Load this trace',
    directoryRow: task => new RegExp(`^Trace task ${task},`),
    traceRow: 'Replay step 7: text_emitted, success',
  },
};
