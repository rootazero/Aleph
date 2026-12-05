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
  pending_config: ["Awaiting configuration", "等待配置"],
};

export const channelStatus = (status: string, chinese: boolean) => statusLabels[status]?.[chinese ? 1 : 0] ?? status;
export const isChannelOnline = (status: string) => status === "running" || status === "connected";

const fieldLabelsZh: Readonly<Record<string, string>> = {
  "Bot Token": "机器人令牌", "Bot Username": "机器人用户名", "Allow DMs": "允许私信", "Allow Groups": "允许群聊",
  "Send Typing Indicator": "显示正在输入", "Allowed Users": "允许的用户", "Allowed Groups": "允许的群组", "Phone Number": "电话号码",
  "Mark as Read": "标记为已读", "Bridge Binary": "桥接程序路径", "Max Restarts": "最大重启次数", "Allowed Chats": "允许的会话",
  "Enabled": "启用", "Database Path": "数据库路径", "Poll Interval (ms)": "轮询间隔（毫秒）", "Require Mention": "要求提及机器人",
  "Bot Name": "机器人名称", "Include Attachments": "包含附件", "Allow From": "允许的发送者", "Group Allow From": "群聊允许的发送者",
  "Region": "地区", "Service Number": "服务号码", "Relay Binding": "中继绑定", "Receive SMS": "接收短信", "Send SMS": "发送短信",
  "Max Segments": "最大短信分段数", "Command TTL (seconds)": "命令有效期（秒）", "App Token": "应用令牌", "Allowed Channels": "允许的频道",
  "IMAP Host": "IMAP 主机", "IMAP Port": "IMAP 端口", "SMTP Host": "SMTP 主机", "SMTP Port": "SMTP 端口",
  "Username": "用户名", "Password": "密码", "From Address": "发件地址", "Use TLS": "使用 TLS", "Poll Interval (seconds)": "轮询间隔（秒）",
  "Folders": "文件夹", "Allowed Senders": "允许的发送者", "Homeserver URL": "主服务器网址", "Access Token": "访问令牌",
  "Display Name": "显示名称", "Allowed Rooms": "允许的房间", "API URL": "API 网址", "Server URL": "服务器网址", "Server": "服务器",
  "Port": "端口", "Nickname": "昵称", "Real Name": "实名", "Channels": "频道", "Secret": "密钥", "Callback URL": "回调网址", "Webhook Path": "Webhook 路径",
  "JID": "JID", "MUC Rooms": "多人聊天室", "Private Key": "私钥", "Relays": "中继", "Allowed Public Keys": "允许的公钥",
  "App ID": "应用 ID", "App Secret": "应用密钥", "Domain": "域名", "Allow Direct Messages": "允许私信", "Allow Group Chats": "允许群聊",
  "Require @Mention in Groups": "在群聊中要求 @ 机器人", "Streaming Output": "流式输出", "Render Mode": "渲染模式", "Typing Indicator": "输入状态提示",
  "Channel Access Token": "频道访问令牌", "Channel Secret": "频道密钥", "Webhook Host": "Webhook 主机", "Webhook Port": "Webhook 端口",
  "Direct Message Policy": "私信策略", "Group Policy": "群聊策略", "Account ID": "账号 ID", "iLink Bot Token": "iLink 机器人令牌",
  "iLink API Base URL": "iLink API 基础网址", "Media CDN Base URL": "媒体 CDN 基础网址", "Split Long Messages": "拆分长消息",
  "Chunk Send Retries": "分段发送重试次数", "Client Secret": "客户端密钥", "Allowed Servers": "允许的服务器",
  "Allowlist only": "仅允许列表", "Only when @mentioned": "仅在被 @ 时", "Open to any group": "允许所有群组", "Open to anyone": "允许所有发送者",
  "Reject all DMs": "拒绝所有私信", "Reject all groups": "拒绝所有群聊", "Require pairing code": "需要配对码",
  "Open": "开放", "Allowlist": "仅允许列表", "Pairing": "配对", "Disabled": "关闭", "Auto": "自动", "Card": "卡片", "Text": "文本",
};

export const channelFieldLabel = (label: string, chinese: boolean) => chinese ? fieldLabelsZh[label] ?? label : label;
