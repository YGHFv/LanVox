import { expect, test } from "@playwright/test";

test("mini viewer fills the viewport when fullscreen API is rejected and Escape restores it", async ({ page }) => {
  await page.addInitScript(() => {
    Element.prototype.requestFullscreen = () => Promise.reject(new Error("fullscreen unavailable"));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  const stage = page.getByRole("region", { name: "屏幕共享", exact: true });
  await stage.getByRole("button", { name: "选择共享窗口 / 屏幕" }).click();
  await stage.getByRole("button", { name: /游戏窗口（演示）/ }).click();
  await stage.getByRole("button", { name: "开始共享", exact: true }).click();
  await stage.getByRole("button", { name: "悬浮小窗观看" }).click();
  await stage.getByRole("button", { name: "全屏观看", exact: true }).click();
  await expect(stage).toHaveAttribute("data-viewer-css-fullscreen", "true");
  await expect.poll(() => stage.evaluate((element) => {
    const bounds = element.getBoundingClientRect();
    return Math.abs(bounds.width - innerWidth) < 2 && Math.abs(bounds.height - innerHeight) < 2;
  })).toBe(true);
  await page.keyboard.press("Escape");
  await expect(stage).not.toHaveAttribute("data-viewer-css-fullscreen", "true");
  await expect(stage).toHaveClass(/is-mini/);
  expect(await stage.evaluate((element) => element.getBoundingClientRect().width)).toBeLessThan(700);
});
