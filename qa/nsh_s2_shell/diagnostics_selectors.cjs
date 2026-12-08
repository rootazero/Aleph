// All product-dependent accessibility names live here. Keep baseline names fixed.
module.exports = {
  baseline: {
    traceInput: 'Trace task ID', loadReplay: 'Load replay',
    subagent: task => `Show subagent details · ${task}`,
    transcript: null, back: null, history: null, traceRow: null,
    traceDenied: 'Trace replay requires operator access.', directoryDenied: 'Trace history requires operator access.',
    childTranscript: 'Child transcript',
  },
  final: {
    traceInput: 'Trace task ID', loadReplay: 'Load replay',
    subagent: task => `Show subagent details · ${task}`,
    transcript: 'Open transcript', back: 'Back to trace',
    history: 'Browse trace history', historyOlder: 'Load older traces', directoryReplay: 'Load this trace',
    directoryRow: task => new RegExp(`^Trace task ${task},`),
    traceRow: 'Replay step 7: text_emitted, success',
    traceDenied: 'Trace replay requires operator access.', directoryDenied: 'Trace history requires operator access.',
    childTranscript: 'Child transcript',
  },
};

module.exports.localize = (variant, chinese) => chinese ? {
  ...module.exports[variant], traceInput: '追踪任务 ID', loadReplay: '加载回放',
  subagent: task => `${variant === 'baseline' ? '展开' : '查看'}子 Agent 详情 · ${task}`,
  transcript: variant === 'final' ? '打开会话记录' : null,
  history: variant === 'final' ? '浏览追踪历史' : null,
  traceDenied: '追踪回放需要操作员权限。', directoryDenied: '追踪历史需要操作员权限。',
  childTranscript: '子会话记录',
} : module.exports[variant];
