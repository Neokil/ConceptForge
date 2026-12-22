import { ServiceIndicator } from "./components/ServiceIndicator";
import { useHashPath } from "./hooks";
import { ConceptPage } from "./pages/ConceptPage";
import { ConceptsPage } from "./pages/ConceptsPage";
import { EntryPage } from "./pages/EntryPage";
import { SettingsPage } from "./pages/SettingsPage";
import { TexturePage } from "./pages/TexturePage";

function Page({ path }: { path: string }) {
  const concept = path.match(/^\/concepts\/(\d+)$/);
  if (concept) return <ConceptPage key={concept[1]} id={Number(concept[1])} />;
  const entry = path.match(/^\/entries\/(\d+)$/);
  if (entry) return <EntryPage key={entry[1]} id={Number(entry[1])} />;
  if (path === "/textures") return <TexturePage />;
  if (path === "/settings") return <SettingsPage />;
  return <ConceptsPage />;
}

export function App() {
  const path = useHashPath();
  return (
    <>
      <nav>
        <a className="brand" href="#/">
          ConceptForge
        </a>
        <a href="#/" className={path === "/" ? "active" : ""}>
          Concepts
        </a>
        <a href="#/textures" className={path === "/textures" ? "active" : ""}>
          Texture-Improver
        </a>
        <a href="#/settings" className={path === "/settings" ? "active" : ""}>
          Settings
        </a>
        <ServiceIndicator />
      </nav>
      <main>
        <Page path={path} />
      </main>
    </>
  );
}
