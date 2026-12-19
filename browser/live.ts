const action = document.querySelector<HTMLButtonElement>("button[data-broadcast]");
action?.addEventListener("click", async () => {
  action.disabled = true;
  const end = action.dataset["broadcast"];
  const response = await fetch(location.pathname, {
    method: "POST",
    headers: { "content-type": "application/json", "x-dither": "1" },
    body: JSON.stringify(end ? { end } : {}),
  }).catch(() => null);
  if (response?.status === 204) {
    location.reload();
    return;
  }
  action.disabled = false;
  document.querySelector("[role=alert]")?.removeAttribute("hidden");
});
