async function showMenu(page, id) {
  const menu = page.locator(`#${id}`);
  if (await menu.getAttribute("open") === null) await menu.locator("summary").click();
}

export async function instanceAction(page, id) {
  await showMenu(page, "instance-menu");
  await page.locator(`#${id}`).click();
}

export async function selectWorld(page, id) {
  await showMenu(page, "instance-menu");
  await page.locator("#world").selectOption(id);
}

export async function toggleWindow(page, id) {
  await showMenu(page, "window-dropdown");
  await page.locator(`[data-view="${id}"]`).click();
}

export async function openWindow(page, id) {
  const item = page.locator(`[data-view="${id}"]`);
  if (await item.getAttribute("aria-pressed") === "false") {
    await toggleWindow(page, id);
    return;
  }
  const tab = page.locator(`[data-dock-tab="${id}"]`);
  if (!await tab.isVisible()) await page.getByRole("button", { name: "Restore window", exact: true }).click();
  await tab.click();
}

export async function resetLayout(page) {
  await showMenu(page, "window-dropdown");
  await page.getByRole("button", { name: "Reset layout", exact: true }).click();
}
