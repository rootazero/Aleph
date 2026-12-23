import { type Translator } from "../i18n";
export function taskDeliveryLabel(status: string, t: Translator): string {
  switch (status.toLowerCase().replaceAll("_", "")) {
    case "delivered": return t("tasks.panel.delivered");
    case "notdelivered": return t("tasks.panel.not_delivered");
    case "notrequested": return t("tasks.panel.not_requested");
    default: return status;
  }
}

export function taskTriggerLabel(source: string, t: Translator): string {
  switch (source.toLowerCase()) {
    case "schedule": return t("tasks.panel.scheduled");
    case "interval": return t("tasks.panel.interval_trigger");
    case "manual": return t("tasks.panel.manual");
    case "wake": return t("tasks.panel.wake");
    case "event": return t("tasks.panel.event");
    default: return source;
  }
}
