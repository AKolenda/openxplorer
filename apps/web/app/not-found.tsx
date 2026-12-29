// SPDX-License-Identifier: AGPL-3.0-only
import Script from 'next/script';
import {NotFoundPage} from '../components/site';
export default function NotFound(){return <><NotFoundPage/><Script src="/assets/interactions.js" strategy="afterInteractive"/></>;}
