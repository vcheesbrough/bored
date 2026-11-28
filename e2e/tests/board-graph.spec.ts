import { test, expect, Page, APIRequestContext, Locator } from '@playwright/test';
import {
  apiCreateBoard,
  apiCreateCard,
  apiCreateColumn,
  apiCreateLink,
  apiDeleteCard,
  apiUpdateCard,
  gotoBoardView,
} from './helpers';

// Board link graph — iteration 86 / card #303.
//
// Graph mode (`/boards/:slug/graph`) shows every card of a visible column as a
// node under its column's header and every link between them as a line with
// an arrowhead at the *after* end. It is a mode of the board page: flipping it
// keeps the board mounted, and the graph follows the board's live state.
//
// Nodes are `.graph-node[data-card-number]`; lines are
// `.graph-edge[data-from][data-to]` (card numbers); a link's reason is an
// "i" badge, `.graph-edge-reason[data-link-id]`, holding a tooltip.
//
// `apiCreateCard` inserts at the top of its column, so cards are created in
// reverse of the order a column should read.

/** Collect panics and disposal traps, which wedge the tab without failing a click. */
function watchForPanics(page: Page) {
  const panics: string[] = [];
  page.on('console', (msg) => {
    if (/panic|already been disposed/i.test(msg.text())) panics.push(msg.text());
  });
  page.on('pageerror', (err) => panics.push(String(err)));
  return panics;
}

/** Open a board straight in graph mode and wait for the graph body. */
async function gotoGraph(page: Page, slug: string) {
  await page.goto(`/boards/${slug}/graph`);
  await expect(page.locator('.graph-body')).toBeVisible();
}

const node = (page: Page, number: number) =>
  page.locator(`.graph-node[data-card-number="${number}"]`);

const edge = (page: Page, from: number, to: number) =>
  page.locator(`.graph-edge[data-from="${from}"][data-to="${to}"]`);

/**
 * The app still responds after whatever the test just did: the search box is
 * a two-way binding, so typing into it and clearing it with Escape only works
 * while the reactive runtime is alive. A panic or a wedged effect fails here
 * even when the action under test appeared to succeed.
 */
async function expectAlive(page: Page) {
  const search = page.locator('.navbar-search-input');
  await search.fill('alive');
  await expect(search).toHaveValue('alive');
  await search.press('Escape');
  await expect(search).toHaveValue('');
}

/** `locator` lies wholly inside the graph body's visible area. */
async function expectInsideGraphBody(locator: Locator) {
  const body = (await locator.page().locator('.graph-body').boundingBox())!;
  const box = (await locator.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(body.x);
  expect(box.y).toBeGreaterThanOrEqual(body.y);
  expect(box.x + box.width).toBeLessThanOrEqual(body.x + body.width);
  expect(box.y + box.height).toBeLessThanOrEqual(body.y + body.height);
}

/** Todo / Doing / Done with a few linked cards, as most tests here need. */
async function linkedBoard(request: APIRequestContext, slug: string) {
  const board = await apiCreateBoard(request, `${slug}-${Date.now()}`);
  const todo = await apiCreateColumn(request, board.name, 'Todo', 0);
  const doing = await apiCreateColumn(request, board.name, 'Doing', 1);
  const done = await apiCreateColumn(request, board.name, 'Done', 2);
  const later = await apiCreateCard(request, todo.id, '# Later work');
  const next = await apiCreateCard(request, todo.id, '# Next work');
  const active = await apiCreateCard(request, doing.id, '# Active work');
  const shipped = await apiCreateCard(request, done.id, '# Shipped work');
  const loose = await apiCreateCard(request, done.id, '# Loose end');
  // Done → Doing → Todo, and down the Todo column.
  const shippedToActive = await apiCreateLink(request, shipped.id, 'successor', active.id);
  const activeToNext = await apiCreateLink(request, active.id, 'successor', next.id);
  const nextToLater = await apiCreateLink(
    request,
    next.id,
    'successor',
    later.id,
    'needs the API first'
  );
  return {
    board,
    columns: { todo, doing, done },
    cards: { later, next, active, shipped, loose },
    links: { shippedToActive, activeToNext, nextToLater },
  };
}

test.describe('board link graph', () => {
  test('renders a node per card and an edge per link', async ({ page, request }) => {
    const { board, cards } = await linkedBoard(request, 'graph-render');
    const panics = watchForPanics(page);

    await gotoGraph(page, board.name);

    await expect(page.locator('.graph-node')).toHaveCount(5);
    for (const card of Object.values(cards)) {
      await expect(node(page, card.number)).toBeVisible();
    }
    // `#N` and the title from the body's first line.
    await expect(node(page, cards.active.number).locator('.graph-node-number')).toHaveText(
      `#${cards.active.number}`
    );
    await expect(node(page, cards.active.number).locator('.graph-node-title')).toHaveText(
      'Active work'
    );

    await expect(page.locator('.graph-edge')).toHaveCount(3);
    await expect(edge(page, cards.shipped.number, cards.active.number)).toHaveCount(1);
    await expect(edge(page, cards.active.number, cards.next.number)).toHaveCount(1);
    await expect(edge(page, cards.next.number, cards.later.number)).toHaveCount(1);

    // Within a column the link reads downward: `next` sits above `later`
    // even though text mode lists `later` first.
    const nextBox = await node(page, cards.next.number).boundingBox();
    const laterBox = await node(page, cards.later.number).boundingBox();
    expect(nextBox!.y).toBeLessThan(laterBox!.y);

    // Each node sits under its own column's header.
    for (const [card, column] of [
      [cards.next, 'Todo'],
      [cards.active, 'Doing'],
      [cards.shipped, 'Done'],
    ] as const) {
      const header = await page
        .locator('.column-view')
        .filter({ has: page.locator('.column-name', { hasText: new RegExp(`^${column}$`, 'i') }) })
        .boundingBox();
      const box = await node(page, card.number).boundingBox();
      expect(box!.x).toBeGreaterThanOrEqual(header!.x);
      expect(box!.x + box!.width).toBeLessThanOrEqual(header!.x + header!.width);
    }

    // The navbar switch says graph mode, and the card lists are hidden.
    await expect(page.getByRole('switch', { name: 'Graph view' })).toHaveAttribute(
      'aria-checked',
      'true'
    );
    await expect(page.locator('.card-item').first()).toBeHidden();

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  // Card #661: a node shows its card's tags on its top line, left of `#N`,
  // cut off with an ellipsis when they do not fit, without growing the node.
  test('a node shows its tags top left, truncated with an ellipsis', async ({ page, request }) => {
    const { board, columns, cards } = await linkedBoard(request, 'graph-tags');
    const short = await apiCreateCard(request, columns.doing.id, '# Short tags', ['bug', 'ui']);
    // Far wider than a node: every tag is the 64-character maximum.
    const longTags = ['a', 'b', 'c'].map((c) => `${c}-${'x'.repeat(62)}`);
    const long = await apiCreateCard(request, columns.doing.id, '# Long tags', longTags);
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);
    await expect(page.locator('.graph-node')).toHaveCount(7);

    // Every tag, `#`-prefixed, in the card's order.
    await expect(node(page, short.number).locator('.graph-node-tag')).toHaveText(['#bug', '#ui']);
    // An untagged card has no tags line at all.
    await expect(node(page, cards.active.number).locator('.graph-node-tags')).toHaveCount(0);

    // Top left: the tags start at the node's left padding, share the top line
    // with the number, end before it, and sit above the title.
    for (const card of [short, long]) {
      const n = node(page, card.number);
      const box = (await n.boundingBox())!;
      const tags = (await n.locator('.graph-node-tags').boundingBox())!;
      const number = (await n.locator('.graph-node-number').boundingBox())!;
      const title = (await n.locator('.graph-node-title').boundingBox())!;
      expect(tags.x - box.x).toBeLessThanOrEqual(10);
      expect(Math.abs(tags.y - number.y)).toBeLessThanOrEqual(1);
      expect(tags.x + tags.width).toBeLessThanOrEqual(number.x);
      expect(tags.y + tags.height).toBeLessThanOrEqual(title.y);
      // The number keeps the right edge, as on an untagged node.
      expect(box.x + box.width - (number.x + number.width)).toBeLessThanOrEqual(10);
    }

    // The long tags are cut off with an ellipsis rather than wrapping or
    // pushing the number out; the short ones fit whole.
    const overflow = (locator: Locator) =>
      locator.evaluate((el) => ({
        clipped: el.scrollWidth > el.clientWidth,
        ellipsis: getComputedStyle(el).textOverflow,
        nowrap: getComputedStyle(el).whiteSpace,
      }));
    expect(await overflow(node(page, long.number).locator('.graph-node-tags'))).toEqual({
      clipped: true,
      ellipsis: 'ellipsis',
      nowrap: 'nowrap',
    });
    expect((await overflow(node(page, short.number).locator('.graph-node-tags'))).clipped).toBe(
      false
    );
    // The node keeps the layout's height whatever its tags.
    const untaggedBox = (await node(page, cards.active.number).boundingBox())!;
    const longBox = (await node(page, long.number).boundingBox())!;
    expect(longBox.height).toEqual(untaggedBox.height);
    // The tags cut off are still readable in the node's hover text.
    await expect(node(page, long.number)).toHaveAttribute(
      'title',
      `#${long.number} Long tags\n${longTags.map((t) => `#${t}`).join(' ')}`
    );
    // The same text is the link's accessible name: number and title first.
    await expect(node(page, long.number)).toHaveAttribute(
      'aria-label',
      `#${long.number} Long tags\n${longTags.map((t) => `#${t}`).join(' ')}`
    );

    // A `#tag` search highlights the tag that kept the node.
    await page.locator('.navbar-search-input').fill('#bu');
    await expect(page.locator('.graph-node')).toHaveCount(1);
    await expect(node(page, short.number).locator('.graph-node-tag-hit')).toHaveText('#bug');
    await page.locator('.navbar-search-clear').click();
    await expect(page.locator('.graph-node-tag-hit')).toHaveCount(0);

    // Tags edited elsewhere show without a reload.
    await apiUpdateCard(request, cards.active.id, { tags: ['fresh'] });
    await expect(node(page, cards.active.number).locator('.graph-node-tag')).toHaveText([
      '#fresh',
    ]);
    await apiUpdateCard(request, short.id, { tags: [] });
    await expect(node(page, short.number).locator('.graph-node-tags')).toHaveCount(0);

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('clicking a node opens its card, an edit shows in the node, and closing stays in graph mode', async ({
    page,
    request,
  }) => {
    const { board, cards } = await linkedBoard(request, 'graph-open');
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);

    await node(page, cards.active.number).click();
    await expect(page).toHaveURL(
      new RegExp(`/boards/${board.name}/graph\\?card=${cards.active.number}$`)
    );
    await expect(page.locator('.modal')).toBeVisible();

    // Edit the body in the modal; the save comes back over SSE and retitles
    // the node.
    await page.locator('.modal-body-rendered').click();
    await page.locator('.modal-body-textarea').fill('# Active work, renamed');
    await expect(node(page, cards.active.number).locator('.graph-node-title')).toHaveText(
      'Active work, renamed'
    );

    // Closing returns to the graph, not to text mode. Closed with Escape:
    // the toolbar's "Restore to board" button raises a wasm-bindgen
    // "closure invoked recursively or after being dropped" page error on
    // every close, in text mode too and on main before this card — the
    // click bubbles into the modal's own handler after the close has
    // dropped it. That is not this card's to fix, and it would trip the
    // panic watch here.
    await page.locator('.modal').press('Escape');
    await expect(page.locator('.modal')).toHaveCount(0);
    await expect(page).toHaveURL(new RegExp(`/boards/${board.name}/graph$`));
    await expect(page.locator('.graph-body')).toBeVisible();
    await expect(node(page, cards.active.number)).toBeVisible();

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('a link chip in a card opened from the graph opens the next card over the graph', async ({
    page,
    request,
  }) => {
    const { board, cards } = await linkedBoard(request, 'graph-chip');
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);

    await node(page, cards.active.number).click();
    await expect(page.locator('.modal-card-number')).toHaveText(
      `#${String(cards.active.number).padStart(3, '0')}`
    );

    // `active` comes before `next`: its "after" chip opens `next` — still
    // over the graph, not back in text mode.
    await page
      .locator('.modal .link-group[data-side="after"] .link-chip-card', {
        hasText: `#${cards.next.number}`,
      })
      .click();
    await expect(page).toHaveURL(
      new RegExp(`/boards/${board.name}/graph\\?card=${cards.next.number}$`)
    );
    await expect(page.locator('.modal-card-number')).toHaveText(
      `#${String(cards.next.number).padStart(3, '0')}`
    );

    await page.locator('.modal').press('Escape');
    await expect(page.locator('.modal')).toHaveCount(0);
    await expect(page).toHaveURL(new RegExp(`/boards/${board.name}/graph$`));
    await expect(page.locator('.graph-body')).toBeVisible();

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('a link added elsewhere appears in the graph without a reload', async ({
    page,
    request,
  }) => {
    const { board, cards } = await linkedBoard(request, 'graph-live-link');
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);
    await expect(page.locator('.graph-edge')).toHaveCount(3);
    // A marker a reload would wipe.
    await page.evaluate(() => ((window as any).__graphNoReload = true));

    await apiCreateLink(request, cards.loose.id, 'successor', cards.later.id);

    await expect(edge(page, cards.loose.number, cards.later.number)).toHaveCount(1);
    await expect(page.locator('.graph-edge')).toHaveCount(4);
    expect(await page.evaluate(() => (window as any).__graphNoReload)).toBe(true);

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('deleting a card removes its node and its edges', async ({ page, request }) => {
    const { board, cards } = await linkedBoard(request, 'graph-delete');
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);
    await expect(edge(page, cards.active.number, cards.next.number)).toHaveCount(1);

    await apiDeleteCard(request, cards.active.id);

    await expect(node(page, cards.active.number)).toHaveCount(0);
    await expect(page.locator(`.graph-edge[data-from="${cards.active.number}"]`)).toHaveCount(0);
    await expect(page.locator(`.graph-edge[data-to="${cards.active.number}"]`)).toHaveCount(0);
    // The link that did not touch it stays.
    await expect(edge(page, cards.next.number, cards.later.number)).toHaveCount(1);
    await expect(page.locator('.graph-node')).toHaveCount(4);

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('a board with no links renders its cards without error', async ({ page, request }) => {
    const board = await apiCreateBoard(request, `graph-nolinks-${Date.now()}`);
    const todo = await apiCreateColumn(request, board.name, 'Todo', 0);
    const done = await apiCreateColumn(request, board.name, 'Done', 1);
    const second = await apiCreateCard(request, todo.id, '# Second');
    const first = await apiCreateCard(request, todo.id, '# First');
    await apiCreateCard(request, done.id, '# Finished');
    const panics = watchForPanics(page);

    await gotoGraph(page, board.name);

    await expect(page.locator('.graph-node')).toHaveCount(3);
    await expect(page.locator('.graph-edge')).toHaveCount(0);
    // Unlinked cards keep their column order: two to a row, left to right.
    const firstBox = await node(page, first.number).boundingBox();
    const secondBox = await node(page, second.number).boundingBox();
    expect(firstBox!.x).toBeLessThan(secondBox!.x);
    expect(firstBox!.y).toBe(secondBox!.y);

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('the switch round-trips text and graph mode, and a reload keeps graph mode', async ({
    page,
    request,
  }) => {
    const { board, cards } = await linkedBoard(request, 'graph-toggle');
    const panics = watchForPanics(page);
    await gotoBoardView(page, board.name);
    const toggle = page.getByRole('switch', { name: 'Graph view' });
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    await expect(page.locator('.card-item')).toHaveCount(5);

    // A search typed in text mode survives the flip: the board view is not
    // remounted, only its mode changes.
    const search = page.locator('.navbar-search-input');
    await search.fill('work');

    await toggle.click();
    await expect(page).toHaveURL(new RegExp(`/boards/${board.name}/graph$`));
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    await expect(page.locator('.graph-body')).toBeVisible();
    await expect(node(page, cards.active.number)).toBeVisible();
    await expect(page.locator('.card-item').first()).toBeHidden();
    await expect(search).toHaveValue('work');

    await toggle.click();
    await expect(page).toHaveURL(new RegExp(`/boards/${board.name}$`));
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    await expect(page.locator('.graph-body')).toHaveCount(0);
    await expect(page.locator('.card-item').first()).toBeVisible();
    await search.fill('');

    // Straight to the graph URL, then a reload: still graph mode.
    await gotoGraph(page, board.name);
    await page.reload();
    await expect(page.locator('.graph-body')).toBeVisible();
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    await expect(page.locator('.graph-node')).toHaveCount(5);

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('the column headers follow the graph when it scrolls sideways', async ({
    page,
    request,
  }) => {
    // Three 370px-minimum columns do not fit 900px, so the graph body
    // scrolls sideways; the header row above it must move with it.
    await page.setViewportSize({ width: 900, height: 800 });
    const { board, cards } = await linkedBoard(request, 'graph-hscroll');
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);
    await expect(page.locator('.graph-node')).toHaveCount(5);

    const body = page.locator('.graph-body');
    expect(await body.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeGreaterThan(100);
    await body.evaluate((el) => {
      el.scrollLeft = 100;
    });
    await expect
      .poll(() => page.locator('.columns-row').evaluate((el) => el.scrollLeft))
      .toBe(100);

    // Still lined up: the Done card sits under the Done header.
    const header = await page
      .locator('.column-view')
      .filter({ has: page.locator('.column-name', { hasText: /^Done$/i }) })
      .boundingBox();
    const box = await node(page, cards.shipped.number).boundingBox();
    expect(box!.x).toBeGreaterThanOrEqual(header!.x);
    expect(box!.x + box!.width).toBeLessThanOrEqual(header!.x + header!.width);

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('nodes follow their columns when the window is resized', async ({ page, request }) => {
    // Columns are `flex: 1`, so their widths follow the window; the graph
    // re-measures the headers (a ResizeObserver on the header row) and lays
    // the nodes out again under them.
    await page.setViewportSize({ width: 1400, height: 800 });
    const { board, cards } = await linkedBoard(request, 'graph-resize');
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);
    await expect(page.locator('.graph-node')).toHaveCount(5);

    const doneHeader = page
      .locator('.column-view')
      .filter({ has: page.locator('.column-name', { hasText: /^Done$/i }) });
    /** Is the Done card horizontally inside the Done header right now? */
    const underItsHeader = async () => {
      const header = await doneHeader.boundingBox();
      const box = await node(page, cards.shipped.number).boundingBox();
      return box!.x >= header!.x && box!.x + box!.width <= header!.x + header!.width;
    };
    expect(await underItsHeader()).toBe(true);
    const before = await node(page, cards.shipped.number).boundingBox();

    await page.setViewportSize({ width: 1800, height: 800 });

    // The header has moved right; the node must follow it.
    await expect.poll(underItsHeader).toBe(true);
    const after = await node(page, cards.shipped.number).boundingBox();
    expect(after!.x).toBeGreaterThan(before!.x + 100);

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('a link with a reason gets an "i" badge whose tooltip shows the whole reason', async ({
    page,
    request,
  }) => {
    const { board, cards, links } = await linkedBoard(request, 'graph-reason');
    // A second reasoned link, with the longest reason the server takes (200
    // characters), so the tooltip must wrap rather than cut it short.
    const long = `${'A long reason that has to wrap across several lines. '.repeat(4)}`.slice(0, 200);
    expect(long).toHaveLength(200);
    const longLink = await apiCreateLink(request, cards.loose.id, 'successor', cards.later.id, long);
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);
    await expect(page.locator('.graph-edge')).toHaveCount(4);

    // A badge for each link with a reason, and none for the two without.
    const badges = page.locator('.graph-edge-reason');
    await expect(badges).toHaveCount(2);
    for (const reasonless of [links.shippedToActive, links.activeToNext]) {
      await expect(
        page.locator(`.graph-edge-reason[data-link-id="${reasonless.id}"]`)
      ).toHaveCount(0);
    }
    // The old on-line text label is gone.
    await expect(page.locator('.graph-edge-label')).toHaveCount(0);

    const badge = page.locator(`.graph-edge-reason[data-link-id="${links.nextToLater.id}"]`);
    const tooltip = badge.locator('[role="tooltip"]');
    await expect(badge).toHaveText(/^i/);
    await expect(tooltip).toBeHidden();
    // The badge is described by its tooltip.
    const tipId = await tooltip.getAttribute('id');
    await expect(badge).toHaveAttribute('aria-describedby', tipId!);

    // Hover shows the reason; moving away hides it again.
    await badge.hover();
    await expect(tooltip).toBeVisible();
    await expect(tooltip).toHaveText('needs the API first');
    await page.mouse.move(0, 0);
    await expect(tooltip).toBeHidden();

    // Keyboard focus shows it too: tab from the search box until the badge
    // has focus.
    await page.locator('.navbar-search-input').focus();
    let focused = false;
    for (let i = 0; i < 40 && !focused; i++) {
      await page.keyboard.press('Tab');
      focused = await badge.evaluate((el) => el === document.activeElement);
    }
    expect(focused).toBe(true);
    await expect(tooltip).toBeVisible();
    await expect(tooltip).toHaveText('needs the API first');

    await expectInsideGraphBody(tooltip);

    // Each badge is named after its own link, so a screen reader says which
    // link a reason belongs to.
    await expect(badge).toHaveAccessibleName(
      `Reason for the link from #${cards.next.number} to #${cards.later.number}`
    );
    await expect(
      page.locator(`.graph-edge-reason[data-link-id="${longLink.id}"]`)
    ).toHaveAccessibleName(
      `Reason for the link from #${cards.loose.number} to #${cards.later.number}`
    );

    // Tab reaches the badge straight after its link's later card (in
    // reading order the Todo column lists `next` above `later`), not after
    // every card on the board.
    await page.keyboard.press('Shift+Tab');
    await expect(node(page, cards.later.number)).toBeFocused();
    await page.keyboard.press('Tab');
    await expect(badge).toBeFocused();

    // Escape dismisses the tooltip without moving focus off the badge…
    await expect(tooltip).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(tooltip).toBeHidden();
    await expect(badge).toBeFocused();
    // …and so it reopens on the next visit.
    await page.locator('.navbar-search-input').focus();
    await badge.focus();
    await expect(tooltip).toBeVisible();
    await page.locator('.navbar-search-input').focus();

    // The long reason is shown whole, and inside the graph body — not
    // clipped by its scrolling.
    const longBadge = page.locator(`.graph-edge-reason[data-link-id="${longLink.id}"]`);
    const longTip = longBadge.locator('[role="tooltip"]');
    await longBadge.hover();
    await expect(longTip).toBeVisible();
    await expect(longTip).toHaveText(long);
    await expectInsideGraphBody(longTip);
    // Wrapped onto several lines rather than run out sideways.
    expect((await longTip.boundingBox())!.height).toBeGreaterThan(40);

    // The pointer can move from the badge onto the tooltip to read it, and
    // it stays open (WCAG 1.4.13, hoverable)…
    const tipBox = (await longTip.boundingBox())!;
    await page.mouse.move(tipBox.x + tipBox.width / 2, tipBox.y + tipBox.height / 2, {
      steps: 8,
    });
    await expect(longTip).toBeVisible();
    // …and Escape dismisses it with the pointer still on it.
    await page.keyboard.press('Escape');
    await expect(longTip).toBeHidden();

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  // Card #662: the navbar search filters the graph as it filters text mode —
  // the same matcher, so text, `#N` (the card and its direct neighbours) and
  // `#tag` queries keep the same cards. A line stays only while both of its
  // cards do. The layout does not move while filtering.
  test('the search filters the graph like text mode, and clearing it restores everything', async ({
    page,
    request,
  }) => {
    const { board, columns, cards, links } = await linkedBoard(request, 'graph-search');
    const tagged = await apiCreateCard(request, columns.done.id, '# Tagged one', ['urgent']);
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);
    await expect(page.locator('.graph-node')).toHaveCount(6);
    await expect(page.locator('.graph-edge')).toHaveCount(3);
    const search = page.locator('.navbar-search-input');
    const reasonBadge = page.locator(`.graph-edge-reason[data-link-id="${links.nextToLater.id}"]`);
    await expect(reasonBadge).toHaveCount(1);
    const activeBefore = (await node(page, cards.active.number).boundingBox())!;

    // Plain text: only the bodies that match. "work" is in every title but
    // "Loose end" and "Tagged one", and all three links join two "work"
    // cards, so they all stay.
    await search.fill('work');
    await expect(page.locator('.graph-node')).toHaveCount(4);
    for (const card of [cards.later, cards.next, cards.active, cards.shipped]) {
      await expect(node(page, card.number)).toBeVisible();
    }
    await expect(node(page, cards.loose.number)).toHaveCount(0);
    await expect(node(page, tagged.number)).toHaveCount(0);
    await expect(page.locator('.graph-edge')).toHaveCount(3);
    // The surviving nodes have not moved.
    expect(await node(page, cards.active.number).boundingBox()).toEqual(activeBefore);

    // Narrower: one card, and so no lines — each of its links has lost its
    // other end.
    await search.fill('shipped');
    await expect(page.locator('.graph-node')).toHaveCount(1);
    await expect(node(page, cards.shipped.number)).toBeVisible();
    await expect(page.locator('.graph-edge')).toHaveCount(0);
    await expect(reasonBadge).toHaveCount(0);

    // `#N` keeps the card and the cards directly linked to it, as in text
    // mode: `active` sits between `shipped` and `next`. `later` is two hops
    // away, so the next → later line (and its reason badge) goes.
    await search.fill(`#${cards.active.number}`);
    await expect(page.locator('.graph-node')).toHaveCount(3);
    for (const card of [cards.shipped, cards.active, cards.next]) {
      await expect(node(page, card.number)).toBeVisible();
    }
    await expect(page.locator('.graph-edge')).toHaveCount(2);
    await expect(edge(page, cards.shipped.number, cards.active.number)).toHaveCount(1);
    await expect(edge(page, cards.active.number, cards.next.number)).toHaveCount(1);
    await expect(edge(page, cards.next.number, cards.later.number)).toHaveCount(0);
    await expect(reasonBadge).toHaveCount(0);
    expect(await node(page, cards.active.number).boundingBox()).toEqual(activeBefore);

    // `#tag` keeps the tagged cards.
    await search.fill('#urgent');
    await expect(page.locator('.graph-node')).toHaveCount(1);
    await expect(node(page, tagged.number)).toBeVisible();

    // Nothing matches: nothing is drawn.
    await search.fill('no card says this');
    await expect(page.locator('.graph-node')).toHaveCount(0);
    await expect(page.locator('.graph-edge')).toHaveCount(0);

    // The filter follows the board live: a matching card created elsewhere
    // appears while the search stands.
    await search.fill('work');
    await expect(page.locator('.graph-node')).toHaveCount(4);
    const more = await apiCreateCard(request, columns.doing.id, '# More work');
    await expect(node(page, more.number)).toBeVisible();
    await expect(page.locator('.graph-node')).toHaveCount(5);

    // Clearing restores the whole graph, reason badge included.
    await page.locator('.navbar-search-clear').click();
    await expect(search).toHaveValue('');
    await expect(page.locator('.graph-node')).toHaveCount(7);
    await expect(page.locator('.graph-edge')).toHaveCount(3);
    await expect(reasonBadge).toHaveCount(1);

    // Text mode agrees with the graph on the same query.
    await search.fill(`#${cards.active.number}`);
    await expect(page.locator('.graph-node')).toHaveCount(3);
    await page.getByRole('switch', { name: 'Graph view' }).click();
    await expect(page).toHaveURL(new RegExp(`/boards/${board.name}(\\?.*)?$`));
    await expect(page.locator('.card-item')).toHaveCount(3);
    await search.fill('');

    await expectAlive(page);
    expect(panics).toEqual([]);
  });

  test('collapsing a column hides its nodes and their edges', async ({ page, request }) => {
    const { board, cards } = await linkedBoard(request, 'graph-collapse');
    const panics = watchForPanics(page);
    await gotoGraph(page, board.name);
    await expect(page.locator('.graph-edge')).toHaveCount(3);

    const doing = page
      .locator('.column-view')
      .filter({ has: page.locator('.column-name', { hasText: /^Doing$/i }) });
    await doing.locator('.column-collapse-btn').click();

    await expect(node(page, cards.active.number)).toHaveCount(0);
    // Both of the Doing card's links go; the Todo link stays.
    await expect(page.locator('.graph-edge')).toHaveCount(1);
    await expect(edge(page, cards.next.number, cards.later.number)).toHaveCount(1);
    await expect(page.locator('.graph-node')).toHaveCount(4);
    // The collapsed column's strip names it.
    await expect(page.locator('.graph-band-collapsed .graph-band-name')).toHaveText(/^doing$/i);

    // And expanding brings them back.
    await doing.locator('.column-expand-btn').click();
    await expect(node(page, cards.active.number)).toBeVisible();
    await expect(page.locator('.graph-edge')).toHaveCount(3);

    await expectAlive(page);
    expect(panics).toEqual([]);
  });
});
