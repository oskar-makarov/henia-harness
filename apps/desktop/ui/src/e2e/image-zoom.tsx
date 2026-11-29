import { createRoot } from 'react-dom/client';
import '../styles/tokens.css';
import '../styles/ds.css';
import '../styles/app.css';
import { Viewer } from '../components/Widgets';
import { demoImages } from '../lib/demoImages';

const shots = [[1600, 900], [900, 1600], [160, 100]].map(([width, height]) => {
  const path = `/image-zoom-${width}-${height}.svg`;
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}"><defs><pattern id="grid" width="100" height="100" patternUnits="userSpaceOnUse"><rect width="100" height="100" fill="#fff" stroke="#444"/></pattern></defs><rect width="100%" height="100%" fill="url(#grid)"/><circle cx="${width / 2}" cy="${height / 2}" r="18" fill="red"/></svg>`;
  demoImages.set(path, `data:image/svg+xml,${encodeURIComponent(svg)}`);
  return { path, caption: `Grid ${width} x ${height}`, width, height };
});
createRoot(document.getElementById('root')!).render(<Viewer shots={shots} at={0} onClose={() => undefined} />);
