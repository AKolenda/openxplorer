// SPDX-License-Identifier: AGPL-3.0-only
import Script from 'next/script';
import {Home} from '../components/site';
export default function Page(){return <><Home/><Script src="/assets/interactions.js" strategy="afterInteractive"/></>;}
