"""Removing an iframe stops its work but keeps a saved window reference readable."""

from pyv8c.async_api import Browser


async def test_removed_frame_keeps_window_readable_and_stops_work():
    browser = (await Browser(real_network=False, cache=False).__aenter__())
    try:
        page = browser.new_profile().new_page()
        (await page.set_content('<body></body>', url='http://a.test/main',
                                 wait_until='commit'))
        page.evaluate("""(() => {
            window.log = [];
            const frame = document.createElement('iframe');
            document.body.appendChild(frame);
            const old = frame.contentWindow;
            window.oldFrameWindow = old;
            old.document.body.innerHTML = '<p>old</p>';
            old.eval(`window.__fired = 0;
                setTimeout(() => { window.__fired = 1; parent.log.push('timer'); }, 40);
                window.__raf = 0;
                requestAnimationFrame(function loop() {
                    window.__raf++;
                    requestAnimationFrame(loop);
                });`);
            setTimeout(() => {
                frame.remove();
                window.rafAtRemoval = old.__raf;
                window.removed = {
                    contentWindowNull: frame.contentWindow === null,
                    contentDocumentNull: frame.contentDocument === null,
                    body: old.document.body.innerHTML,
                    url: old.document.URL,
                    navigator: typeof old.navigator,
                    location: typeof old.location,
                    evalResult: old.eval('1 + 2'),
                    dateEqual: !isNaN(new Date('999-12-01').getTime())
                               && new Date('999-12-01').getTime()
                                  === new Date('12/1/999').getTime(),
                };
                document.body.appendChild(frame);
                window.reinserted = frame.contentWindow !== old
                    && frame.contentDocument.body.textContent === '';
                setTimeout(() => { window.done = true; }, 90);
            }, 10);
        })()""")
        await page.wait_for('window.done === true', timeout=3)
        removed = page.evaluate('window.removed')
        assert removed == {
            'contentWindowNull': True,
            'contentDocumentNull': True,
            'body': '<p>old</p>',
            'url': 'about:blank',
            'navigator': 'object',
            'location': 'object',
            'evalResult': 3,
            'dateEqual': True,
        }
        assert page.evaluate('window.reinserted') is True
        assert page.evaluate("""[
            window.oldFrameWindow.__fired,
            window.oldFrameWindow.__raf === window.rafAtRemoval,
            window.log.length]""") == [0, True, 0]
        children = tuple(page._child_pages)
        assert children
        await page.close()
        assert all(child.closed for child in children)
    finally:
        await browser.close()
