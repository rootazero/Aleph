export function taskDeliveryLabel(status: string, chinese = false): string {
  switch (status.toLowerCase().replaceAll("_", "")) {
    case "delivered": return chinese ? "已投递" : "Delivered";
    case "notdelivered": return chinese ? "未送达" : "Not delivered";
    case "notrequested": return chinese ? "无需投递" : "Not requested";
    default: return status;
  }
}

export function taskTriggerLabel(source: string, chinese = false): string {
  switch (source.toLowerCase()) {
    case "schedule": return chinese ? "计划触发" : "Scheduled";
    case "interval": return chinese ? "间隔触发" : "Interval";
    case "manual": return chinese ? "手动" : "Manual";
    case "wake": return chinese ? "唤醒" : "Wake";
    case "event": return chinese ? "事件" : "Event";
    default: return source;
  }
}
