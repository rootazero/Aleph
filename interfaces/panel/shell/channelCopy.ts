export const channelDescriptionsZh: Readonly<Record<string, string>> = {
  telegram: "通过 Bot API 轮询接入 Telegram",
  discord: "通过 Discord Gateway 接入，支持斜杠命令",
  whatsapp: "通过桥接程序接入 WhatsApp",
  imessage: "通过 chat.db 接入 macOS 原生 iMessage",
  feishu: "通过 WebSocket 订阅飞书或 Lark 的事件",
  slack: "通过 Socket Mode 接入 Slack",
  email: "使用 IMAP 收信，使用 SMTP 发信",
  matrix: "通过 Client-Server API 接入 Matrix",
  signal: "通过 signal-cli REST API 接入 Signal",
  mattermost: "通过 Bot API 接入 Mattermost",
  irc: "接入经典 IRC，支持 TLS",
  webhook: "通过通用 HTTP Webhook 接入自定义服务",
  xmpp: "接入 XMPP/Jabber，支持多人聊天室",
  nostr: "通过中继接入去中心化 Nostr 网络",
  line: "通过 Messaging API Webhook 接入 LINE",
  wechat: "通过 iLink 机器人账号接入微信",
  qq: "通过官方机器人网关接入 QQ",
  sms: "通过电信中继收发短信。实验功能，需要绑定中继，覆盖范围取决于运营商。",
  voice_call: "通过电信中继接打电话。实验功能，需要绑定已认证的中继。",
};

const statusLabels: Record<string, [string, string]> = {
  connected: ["Connected", "已连接"],
  running: ["Running", "运行中"],
  starting: ["Starting", "启动中"],
  stopped: ["Stopped", "已停止"],
  disconnected: ["Disconnected", "已断开"],
  connecting: ["Connecting", "连接中"],
  reconnecting: ["Reconnecting", "重连中"],
  stopping: ["Stopping", "停止中"],
  error: ["Error", "错误"],
  disabled: ["Disabled", "未启用"],
};

export const channelStatus = (status: string, chinese: boolean) => statusLabels[status]?.[chinese ? 1 : 0] ?? status;
export const isChannelOnline = (status: string) => status === "running" || status === "connected";
