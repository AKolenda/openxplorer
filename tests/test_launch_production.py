#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise the actual Next.js static export over local HTTP after pnpm build.

Checks React hydration, metadata, keyboard controls, preview isolation and
mobile iframe disposal. Uses fictional preview data; does not deploy or access
native files, real network shares, credentials or external applications.
"""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from xml.etree import ElementTree
import json
import os

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT/'apps/web/out'
VERSION = json.loads((ROOT/'package.json').read_text())['version']
checks, errors = [], []


def check(name, yes=True):
    assert yes, name
    checks.append(name)
    print('PASS', name, flush=True)


class Handler(SimpleHTTPRequestHandler):
    def log_message(self, *_args):
        pass


def main():
    if not (OUT/'index.html').is_file():
        raise SystemExit('Run pnpm build before the production website checks.')
    server = ThreadingHTTPServer(('127.0.0.1',0), partial(Handler,directory=str(OUT)))
    Thread(target=server.serve_forever,daemon=True).start()
    base = f'http://127.0.0.1:{server.server_port}'
    try:
        with sync_playwright() as pw:
            launch = {'args':['--no-sandbox']}
            if os.environ.get('CHROMIUM'):
                launch['executable_path'] = os.environ['CHROMIUM']
            browser = pw.chromium.launch(**launch)
            page = browser.new_page(viewport={'width':1440,'height':1000},reduced_motion='reduce')
            page.set_default_timeout(8000)
            page.on('pageerror',lambda error:errors.append(str(error)))
            for path, canonical in [('/','/'),('/download/','/download/'),('/source/','/source/'),
                                    ('/docs/interface/','/docs/interface/'),('/docs/','/docs/introduction/')]:
                response = page.goto(base+path)
                page.wait_for_timeout(150)
                check(path+' production page loads',response.status==200)
                check(path+' canonical points to confirmed domain',page.locator('link[rel=canonical]').get_attribute('href')=='https://openxplorer.app'+canonical)
                check(path+' social sharing metadata is complete',
                      page.locator('meta[property="og:image"]').get_attribute('content')=='https://openxplorer.app/assets/screenshots/explorer-light.png' and
                      page.locator('meta[name="twitter:card"]').get_attribute('content')=='summary_large_image')
                check(path+' has one primary heading',page.locator('h1').count()==1)
            page.goto(base+'/')
            page.wait_for_timeout(200)
            check('Hero tour screenshot loads eagerly at high priority',
                  page.locator('.tour-frame img').get_attribute('loading') in (None,'eager') and
                  page.locator('.tour-frame img').get_attribute('fetchpriority')=='high')
            check('Header links to the public repository',page.locator('.header-nav a[href="https://github.com/AKolenda/openxplorer"]').count()==1)
            download=page.locator('.hero .button.primary')
            check('Download button opens the download page',
                  download.inner_text().strip()=='Download' and
                  download.get_attribute('href')=='/download/')
            check('Native file dragging links to its compatibility guide',page.locator('.details a[href="/docs/interface/#file-drag-drop"]').count()==1)
            check('Homepage runs no embedded explorer',page.locator('iframe').count()==0)
            for width in [320,390,768,959]:
                page.set_viewport_size({'width':width,'height':844})
                page.wait_for_timeout(120)
                check(f'{width}px homepage has no page overflow',page.evaluate('document.documentElement.scrollWidth<=innerWidth+1'))
                check(f'{width}px download call to action fits',download.evaluate('(e)=>{const r=e.getBoundingClientRect();return r.left>=0&&r.right<=innerWidth}'))
            page.set_viewport_size({'width':1440,'height':1000})
            api = 'https://api.github.com/repos/AKolenda/openxplorer/releases/latest'
            files = 'https://github.com/AKolenda/openxplorer/releases/download/v9.8.7/'
            names = ['openxplorer_9.8.7_all.deb','openxplorer-9.8.7-1.fc45.x86_64.rpm',
                     'openxplorer-9.8.7-1.opensuse_tumbleweed.x86_64.rpm',
                     'openxplorer-9.8.7-1-x86_64.pkg.tar.zst','OpenXplorer-9.8.7-x86_64.AppImage']
            assets = [{'name':name,'size':12_906_536,'browser_download_url':files+name} for name in
                      ['OpenXplorer-9.8.7-x86_64.AppImage.zsync','openxplorer-9.8.7-source.zip',*names]]
            page.route(api,lambda route:route.fulfill(
                json={'tag_name':'v9.8.7','assets':assets},
                headers={'Access-Control-Allow-Origin':'*'}))
            page.goto(base+'/download/')
            page.get_by_role('heading',name='OpenXplorer 9.8.7').wait_for()
            hrefs = 'links=>links.map(link=>link.href)'
            cards = page.locator('[data-release-asset]')
            check('Download page links each package to its file on GitHub',
                  cards.evaluate_all(hrefs)==[files+name for name in names])
            check('Download page shows the size of each package',page.get_by_text('12.9 MB').count()==5)
            for width in [320,390,768]:
                page.set_viewport_size({'width':width,'height':844})
                check(f'{width}px download page has no page overflow',page.evaluate('document.documentElement.scrollWidth<=innerWidth+1'))
            page.set_viewport_size({'width':1440,'height':1000})
            page.unroute(api)
            page.route(api,lambda route:route.fulfill(status=403,json={},headers={'Access-Control-Allow-Origin':'*'}))
            page.goto(base+'/download/')
            page.wait_for_timeout(200)
            check('Download page opens the latest release when GitHub does not answer',
                  set(cards.evaluate_all(hrefs))=={'https://github.com/AKolenda/openxplorer/releases/latest'})
            page.goto(base+'/docs/introduction/')
            page.wait_for_timeout(200)
            page.locator('[data-search-open]').first.click()
            page.locator('#docs-search-input').fill('drag')
            check('Search works after production hydration',page.locator('#docs-search-results a').count()>0)
            page.keyboard.press('Escape')
            check('Search Escape restores focus',page.locator('[data-search-open]').first.evaluate('(e)=>document.activeElement===e'))
            page.locator('[data-product-demo]').scroll_into_view_if_needed()
            page.wait_for_function('document.querySelector("[data-product-demo]").dataset.phase==="ready"')
            check('Production hydration preserves the inert iframe template',page.locator('[data-demo-template]').evaluate('(e)=>e.content.querySelectorAll("iframe").length')==1)
            check('Desktop production preview loads in a script-only sandbox',
                  page.locator('iframe').count()==1 and page.locator('iframe').get_attribute('sandbox')=='allow-scripts')
            theme = page.locator('[data-demo-command="theme"]')
            tour = page.frame_locator('iframe')
            theme.click()
            tour.locator('html[data-theme="dark"]').wait_for()
            page.set_viewport_size({'width':390,'height':844})
            page.locator('iframe').wait_for(state='detached')
            page.set_viewport_size({'width':1440,'height':1000})
            page.locator('[data-product-demo]').scroll_into_view_if_needed()
            page.wait_for_function('document.querySelector("[data-product-demo]").dataset.phase==="ready"')
            check('Desktop re-entry preserves the selected dark tour theme',
                  tour.locator('html').get_attribute('data-theme')=='dark' and
                  tour.locator('#picture').get_attribute('src').endswith('-dark.png') and
                  theme.get_attribute('data-demo-value')=='light')
            theme.click()
            tour.locator('html[data-theme="light"]').wait_for()
            check('First theme click after re-entry switches to light',
                  tour.locator('#picture').get_attribute('src').endswith('-light.png') and
                  theme.get_attribute('data-demo-value')=='dark')
            for width in [320,390,768,959]:
                page.set_viewport_size({'width':width,'height':844})
                page.wait_for_timeout(120)
                check(f'{width}px removes the running iframe',page.locator('iframe').count()==0 and len(page.frames)==1)
                check(f'{width}px guide has no page overflow',page.evaluate('document.documentElement.scrollWidth<=innerWidth+1'))
            page.goto(base+'/docs/interface/')
            page.locator('[data-menu-toggle]').click()
            check('Production mobile menu opens',page.locator('[data-mobile-nav]').is_visible())
            check('Production mobile menu shows every guide',page.locator('.mobile-doc-group a').count()==10)
            page.keyboard.press('Escape')
            check('Mobile menu Escape restores focus',page.locator('[data-menu-toggle]').evaluate('(e)=>document.activeElement===e'))
            page.set_viewport_size({'width':1440,'height':1000})
            page.wait_for_timeout(150)
            check('Documentation displays the current release',page.locator('.docs-label code').inner_text()==VERSION)
            check('Documentation release label fits its sidebar',page.locator('.docs-label').evaluate('(e)=>e.scrollWidth<=e.clientWidth'))
            page.goto(base+'/source/')
            check('Source page omits maintainer-only configuration instructions','apps/web/lib/site.ts' not in page.locator('main').inner_text())
            check('Source page links to the public GitHub repository',page.locator('main a[href="https://github.com/AKolenda/openxplorer"]').count()==1)
            check('Removed design lab is not published',page.goto(base+'/concepts/').status==404)
            check('No production JavaScript or React hydration errors',not errors)
            browser.close()
    finally:
        server.shutdown()
        server.server_close()
    check('robots.txt publishes the sitemap','Sitemap: https://openxplorer.app/sitemap.xml' in (OUT/'robots.txt').read_text())
    check('Website export contains no release downloads',not (OUT/'downloads').exists())
    ns = '{http://www.sitemaps.org/schemas/sitemap/0.9}'
    urls = ElementTree.fromstring((OUT/'sitemap.xml').read_text()).findall(ns+'url/'+ns+'loc')
    check('Sitemap includes ten guides plus home, download and source',len(urls)==13)
    check('Sitemap contains only confirmed first-party pages',all(url.text.startswith('https://openxplorer.app/') and '/concepts/' not in url.text for url in urls))
    result = ROOT/'test-results/launch-production.json'
    result.parent.mkdir(exist_ok=True)
    result.write_text(json.dumps({'passed':True,'checks':len(checks),'details':checks,
        'scope':'Next.js production static export served on local HTTP; Chromium hydration, metadata, desktop preview, keyboard controls and mobile iframe disposal. No deployment or native application validation.'},indent=2)+'\n')
    print('Passed',len(checks),'production launch checks')


if __name__=='__main__':
    main()
