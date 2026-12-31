// SPDX-License-Identifier: AGPL-3.0-only
import Script from 'next/script';
import {DownloadPage} from '../../components/site';
import {pageMetadata} from '../../lib/site';
export const metadata=pageMetadata('Download','Download OpenXplorer for Ubuntu, Debian, Zorin OS, Fedora, openSUSE and Arch, or as an AppImage or Flatpak.','/download/');
export default function Page(){return <><DownloadPage/><Script src="/assets/interactions.js" strategy="afterInteractive"/></>;}
