import { test, expect, Page } from '@playwright/test';
import {
  apiCreateBoard,
  apiCreateCard,
  apiCreateColumn,
  apiCreateLink,
  apiUpdateCard,
  gotoBoardView,
  openChooser,
} from './helpers';

/**
 * Card #459 — live `AuditAppended` events into an open history drawer.
 *
 * `audit-history.spec.ts` and `audit-history-drawer.spec.ts` check what the
 * drawer *fetches* when it opens. This file checks what it does with the
 * events that arrive while it stays open (`history_panel.rs`, the
 * `sse_event` effect): a new in-scope row is inserted at the top, and an
 * entry outside a column or card drawer's scope is ignored.
 *
 * Every test follows the same shape:
 *
 *  1. Wait for the board's event stream to open, then open the drawer and
 *     wait for a row it fetched. That row is what proves the fetch has
 *     landed: a live entry inserted before the fetched list is set would be
 *     overwritten by it, which is a race in the test, not the code under test.
 *  2. Mutate through the API. Out-of-scope mutations go first, and each API
 *     call returns only after its audit row has been broadcast, so by the time
 *     the in-scope row shows, the out-of-scope events have already been
 *     applied (or ignored). Asserting their absence then is not a race.
 *  3. Assert the drawer made no second history request, so the new row came
 *     from the event, not from a refetch.
 */

/** Open the board page and wait until its event stream is connected. */
async function gotoBoardWithEvents(page: Page, boardSlug: string, boardId: string) {
  const eventsReady = page.waitForResponse(
    response =>
      response.request().method() === 'GET' &&
      response.url().includes(`/api/events?board_id=${boardId}`) &&
      response.ok()
  );
  await gotoBoardView(page, boardSlug);
  await eventsReady;
}

/**
 * Count every GET the page makes to a history endpoint, from now on. The
 * drawer fetches once when it opens; any later request would mean a row could
 * have come from a refetch rather than from the live event.
 */
function countHistoryFetches(page: Page): () => number {
  let count = 0;
  page.on('request', req => {
    if (req.method() === 'GET' && /\/api\/(boards|columns|cards)\/[^/]+\/history/.test(req.url())) {
      count += 1;
    }
  });
  return () => count;
}

const row = (page: Page, entityId: string) =>
  page.locator(`.history-drawer .history-row[data-entity-id="${entityId}"]`);

test.describe('Audit history drawer — live entries', () => {
  test('board drawer inserts a new entry at the top without reopening', async ({
    page,
    request,
  }) => {
    const board = await apiCreateBoard(request, `audit-live-board-${Date.now()}`);
    const col = await apiCreateColumn(request, board.name, 'Column');
    const existing = await apiCreateCard(request, col.id, '# Already there');

    await gotoBoardWithEvents(page, board.name, board.id);
    const historyFetches = countHistoryFetches(page);
    await page.locator('.navbar-history-btn').click();
    await expect(page.locator('.history-drawer-title')).toHaveText('Board history');
    await expect(row(page, existing.id)).toBeVisible();

    const added = await apiCreateCard(request, col.id, '# Arrived live');

    const addedRow = row(page, added.id);
    await expect(addedRow.locator('.history-badge-create')).toBeVisible({ timeout: 5000 });
    await expect(addedRow.locator('.history-headline')).toHaveText(
      'Created card «Arrived live»'
    );
    // Newest first, like the fetched list.
    await expect(page.locator('.history-drawer .history-row').first()).toHaveAttribute(
      'data-entity-id',
      added.id
    );
    // The fetched row is still there: the event added to the list, not replaced it.
    await expect(row(page, existing.id)).toBeVisible();
    expect(historyFetches()).toBe(1);
  });

  test('column drawer takes an entry in its column and ignores one in another', async ({
    page,
    request,
  }) => {
    const board = await apiCreateBoard(request, `audit-live-col-${Date.now()}`);
    const todo = await apiCreateColumn(request, board.name, 'Todo', 0);
    const other = await apiCreateColumn(request, board.name, 'Other', 1);
    const existing = await apiCreateCard(request, todo.id, '# Todo already');

    await gotoBoardWithEvents(page, board.name, board.id);
    const historyFetches = countHistoryFetches(page);
    await openChooser(page);
    await page
      .locator('.chooser-col-row')
      .filter({ hasText: 'Todo' })
      .locator('[title="Column history"]')
      .click();
    await expect(page.locator('.history-drawer-title')).toHaveText('Column history');
    await expect(row(page, existing.id)).toBeVisible();

    // Out of scope first: same board, so the event does reach this tab.
    const elsewhere = await apiCreateCard(request, other.id, '# In Other');
    const inScope = await apiCreateCard(request, todo.id, '# Todo live');

    await expect(row(page, inScope.id).locator('.history-badge-create')).toBeVisible({
      timeout: 5000,
    });
    await expect(page.locator('.history-drawer .history-row').first()).toHaveAttribute(
      'data-entity-id',
      inScope.id
    );
    await expect(row(page, elsewhere.id)).toHaveCount(0);
    expect(historyFetches()).toBe(1);
  });

  test('card drawer takes its own card and link entries and ignores other cards', async ({
    page,
    request,
  }) => {
    const board = await apiCreateBoard(request, `audit-live-card-${Date.now()}`);
    const col = await apiCreateColumn(request, board.name, 'Column');
    const mine = await apiCreateCard(request, col.id, '# Mine');
    const other = await apiCreateCard(request, col.id, '# Other');
    const third = await apiCreateCard(request, col.id, '# Third');

    await gotoBoardWithEvents(page, board.name, board.id);
    const historyFetches = countHistoryFetches(page);
    await page.locator('.card-item').filter({ hasText: 'Mine' }).click();
    await expect(page.locator('.card-float-panel')).toBeVisible();
    await page.locator('.card-float-panel [title="Card history"]').click();
    await expect(page.locator('.history-drawer-title')).toHaveText('Card history');
    await expect(row(page, mine.id)).toBeVisible();
    await expect(row(page, other.id)).toHaveCount(0);

    // A card's own row: another card's edit is ignored, this card's edit lands.
    await apiUpdateCard(request, other.id, { body: '# Other edited' });
    await apiUpdateCard(request, mine.id, { body: '# Mine edited' });

    const mineUpdate = row(page, mine.id).filter({
      has: page.locator('.history-badge-update'),
    });
    await expect(mineUpdate.locator('.history-headline')).toHaveText(
      'Renamed card to «Mine edited»',
      { timeout: 5000 }
    );
    await expect(row(page, other.id)).toHaveCount(0);

    // A link row belongs to both its ends: a link between two other cards is
    // ignored, a link with this card at one end lands.
    const unrelatedLink = await apiCreateLink(request, other.id, 'successor', third.id);
    const myLink = await apiCreateLink(request, mine.id, 'successor', other.id);

    await expect(row(page, myLink.id).locator('.history-badge-create')).toBeVisible({
      timeout: 5000,
    });
    await expect(page.locator('.history-drawer .history-row').first()).toHaveAttribute(
      'data-entity-id',
      myLink.id
    );
    await expect(row(page, unrelatedLink.id)).toHaveCount(0);
    await expect(row(page, other.id)).toHaveCount(0);
    expect(historyFetches()).toBe(1);
  });
});
