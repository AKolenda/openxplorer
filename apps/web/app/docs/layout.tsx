// SPDX-License-Identifier: AGPL-3.0-only
import Script from 'next/script';
import type { ReactNode } from 'react';

// site.js includes interactions.js. Loading both would let the first script
// initialize search before the guide data is available.
export default function DocsLayout({children}:{children:ReactNode}){
 return <>{children}<Script src="/assets/site.js" strategy="afterInteractive"/></>;
}
