# OpenXplorer

**The Windows 11 File Explorer you know, native on Linux.** Built for Zorin OS first, and at home on Ubuntu, Debian, Fedora, openSUSE, Arch and anywhere Flatpak runs.

<a href="https://github.com/AKolenda/openxplorer/releases/latest"><img src="https://img.shields.io/github/v/release/AKolenda/openxplorer?style=for-the-badge&label=Download&labelColor=0067c0&color=004e8c&logo=linux&logoColor=white" alt="Download OpenXplorer" height="40"></a>

**[Website](https://openxplorer.app)** · **[Take the tour](https://openxplorer.app/tour/)** · **[Installation](docs/installation.md)** · **[Documentation](docs/introduction.md)** · **[What's new](CHANGELOG.md)**

![OpenXplorer browsing fictional sample files](apps/web/public/assets/screenshots/explorer-light.png)

## Cambios de este fork

Este fork conserva los iconos Fluent de OpenXplorer por defecto y añade la opción de usar los iconos del tema del escritorio (por ejemplo, Yaru) sin el parpadeo que causaba sustituirlos con archivos de imagen:

- **Iconos Fluent por defecto:** al instalar o actualizar, OpenXplorer sigue mostrando sus propios iconos.
- **Usar iconos del sistema:** en *Configuración → Apariencia → Iconos*, activa **Usar iconos del sistema** (`useSystemIcons` en `~/.config/winspace/settings.json`). Los archivos, carpetas, unidades, lugares, la navegación y los comandos pasan a usar los nombres estándar del tema de iconos del escritorio y siguen los cambios de tema al instante.
- **Mantener los iconos originales en la barra lateral:** junto a la opción anterior, activa **Mantener los iconos originales en la barra lateral** (`keepSidebarIcons`). Con **Usar iconos del sistema** activado, el panel de navegación conserva los iconos Fluent de OpenXplorer, más rápidos de reconocer, mientras el resto de la ventana usa el tema del escritorio. Desactivada, el tema del escritorio también dibuja la barra lateral.
- **Volver a los iconos Fluent:** desactiva **Usar iconos del sistema**. Si antes habías configurado `fileIcons` con `~/.local/bin/openxplorer-yaru-icons`, ejecuta `~/.local/bin/openxplorer-yaru-icons --reset` para quitar esas entradas; mientras el modo del sistema esté activo no se usan.
- **Integración conservada:** acciones de Konvert/Nautilus como scripts y menús de servicio KDE, submenús anidados, y los accesos de MEGA y Dropbox en *Este equipo*.
- **Respaldo y restauración:** las copias de la configuración están en `~/.config/winspace/settings.json.pre-yaru-icons` y `~/.config/winspace/settings.json.pre-native-icons`; para volver a una copia, cierra OpenXplorer y copia el respaldo sobre `settings.json`.

## Why OpenXplorer

- **Feels like home.** Windows 11's command bar, tabs you can drag out like Chrome's, split panes, a folder tree, Details, Compact, Tiles, Content and Gallery views, Group by, Folder Options and the keyboard shortcuts your fingers already know.
- **Your whole network in one window.** SMB shares, SFTP, FTP, WebDAV and NFS, with Previous Versions straight from your NAS's snapshots.
- **Find anything fast.** Windows search syntax, content search and an optional filename index that answers instantly.
- **Archives are just folders.** Open ZIP, TAR and 7z files like folders, and make them from **Compress to**.
- **Hard to break.** Undo for file operations, a real Recycle Bin, and previews in separate processes so no damaged file can freeze the window.
- **Your default, everywhere.** Make it the default file manager, including the Open and Save dialogs of other apps.
- **Light and dark**, fast in folders of 100,000 items, free and open source, no account needed.

![Two panes side by side showing the same fictional folder](apps/web/public/assets/screenshots/split-view.png)

*The native GTK 4 app, shown with fictional sample files.*

## Star history

<a href="https://www.star-history.com/#akolenda/openxplorer&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=akolenda/openxplorer&type=Date&theme=dark">
    <img alt="OpenXplorer GitHub stars over time" src="https://api.star-history.com/svg?repos=akolenda/openxplorer&type=Date">
  </picture>
</a>

## Contribute

Want to report a bug, request a code change, or suggest something else? [Open a pull request](https://github.com/AKolenda/openxplorer/compare). Only collaborators can open issues.

If you don’t have a fix yet, a [draft PR](CONTRIBUTING.md#pull-requests) with a small example that reproduces the problem or a proposed documentation change is welcome. Please [report security vulnerabilities privately](SECURITY.md).

## License

[AGPL-3.0-only](LICENSE). Independent project; not affiliated with Microsoft. No warranty.
