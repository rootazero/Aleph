async function openPanel() {
  const destination = new URL(document.querySelector("#panel-entry").href);
  const query = new URLSearchParams(location.search);
  const tickets = query.getAll("bt");
  const ticket = tickets.length === 1 ? tickets[0] : null;

  if (!destination.hash) destination.hash = location.hash;
  if (destination.hash === "#/memory" && query.get("view") === "table") {
    destination.hash = "#/memory?view=table";
  }
  history.replaceState(null, "", location.pathname + location.hash);

  if (ticket && location.protocol === "https:") {
    try {
      await fetch("/v1/session", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ legacy_bootstrap_ticket: ticket }),
        referrerPolicy: "no-referrer",
        signal: AbortSignal.timeout(10000),
      });
    } catch {
      // The Panel can still use an existing session or offer interactive pairing.
    }
  }
  location.replace(destination);
}

void openPanel();
