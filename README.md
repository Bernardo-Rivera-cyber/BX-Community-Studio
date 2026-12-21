# BX Community Studio

Launcher de Minecraft en Rust con interfaz Slint. Esta primera versión consulta el catálogo público de Cloudflare R2 y muestra la instancia NightfallCraft si está publicada.

## Estado actual

Al abrirse, la ventana aparece sin esperar a la red y una tarea en segundo plano hace una única consulta HTTPS al catálogo:

```text
https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/modpacks-servers/NightfallCraft%20-%20The%20Casket%201.9/catalog.json
```

El nombre, la descripción, la versión, Minecraft y el cargador se leen de la respuesta real. Si la consulta falla, el catálogo no es válido o la instancia no está publicada como activa, la interfaz muestra ese estado en lugar de inventar datos.

Todavía no hay inicio de sesión, descarga o instalación de mods, sincronización, feed de eventos ni ejecución de Minecraft. El launcher solo lee el catálogo; aún no descarga el manifiesto ni los archivos del modpack.

La interfaz no usa navegador embebido, temporizadores ni animaciones. La consulta tiene un límite de ocho segundos y un tamaño máximo de 128 KiB, y ocurre en un hilo separado para no bloquear la ventana. El perfil Release optimiza el tamaño del ejecutable. Hay que volver a medir el arranque y los recursos con esta consulta incorporada; las mediciones de la demo anterior no representan esta versión.

Windows es la plataforma de esta primera validación. Slint está configurado para Windows, X11 y Wayland, pero la compilación y ejecución en Linux todavía no se han probado.

## Compilar y ejecutar

Requiere Rust y Cargo 1.95 o posterior.

```powershell
cargo run --release
```

Para compilar sin iniciar:

```powershell
cargo build --release
```

En Windows, el ejecutable queda en `target\release\bx-community-studio.exe`. `target` está excluido del repositorio mediante `.gitignore`.

## Estructura

- `src\main.rs`: inicia la ventana y consulta el catálogo fuera del hilo de interfaz.
- `src\catalog.rs`: obtiene y valida la entrada publicada para NightfallCraft.
- `ui\main.slint`: interfaz y estados de conexión.
- `build.rs`: compila la interfaz Slint durante la compilación de Rust.
- `Cargo.toml` y `Cargo.lock`: dependencias y versiones fijadas.

## Licencias

El código de BX Community Studio no incluye una licencia de reutilización. Slint se usa bajo su licencia Royalty-free para aplicaciones de escritorio propietarias y la interfaz muestra la atribución requerida. Consulta los [términos oficiales de Slint](https://slint.dev/legal/license/). Las dependencias conservan sus propias licencias.

## Siguientes pasos

1. Medir arranque, memoria y CPU con la consulta del catálogo activa.
2. Probar la compilación y ejecución en Linux.
3. Cuando esté disponible el acceso necesario, integrar autenticación Microsoft/Minecraft, sincronización del modpack y lanzamiento del juego.
