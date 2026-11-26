import type { ReactNode } from 'react';
import './global.css';

export const metadata = {
  title: 'SuperRepo Tasks',
  description: 'Todo app on a Palantir ontology, built with SuperRepo',
};

export default function RootLayout({ children }: { children: ReactNode }) {
  return (
    <html lang="en">
      <body>{children}</body>
    </html>
  );
}
