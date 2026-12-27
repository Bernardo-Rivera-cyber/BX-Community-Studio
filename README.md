# BX Community Studio

Launcher de Minecraft en Rust y Slint para Windows. Consulta el catálogo público de Cloudflare R2 y prepara NightfallCraft para jugar.

## Estado actual

Al abrirse, la ventana consulta en segundo plano el catálogo:

```text
https://pub-a082cd450cbb482897cfd0ec918773a2.r2.dev/modpacks-servers/NightfallCraft%20-%20The%20Casket%201.9/catalog.json
```

El nombre, la descripción, la versión, Minecraft y el cargador se leen de la respuesta real. Si la consulta falla, la instancia no aparece como disponible.

La pantalla principal muestra los datos reales de NightfallCraft, usa el fondo de mundo proporcionado y presenta tarjetas reservadas para futuras instancias. **Instalar**, **Actualizar** y **Jugar** comparten el flujo de inicio: abre la autenticación oficial de Microsoft en el navegador, valida la licencia y el perfil de Minecraft, sincroniza los mods `.jar`, prepara Java 17 y Forge, descarga los archivos oficiales de Minecraft y abre el juego.

**Cambiar skin** permite escoger un PNG, elegir el modelo clásico o delgado y solicitar su actualización en el perfil oficial de Minecraft. El launcher valida tamaño, cabecera PNG y dimensiones (64×64 o 64×32). La carga requiere una sesión Microsoft/Minecraft válida.

**Ajustes** incluye cuatro apartados funcionales:

- **Launcher:** ocultar la ventana al iniciar el juego y mostrarla de nuevo cuando Minecraft se cierre.
- **Juego:** pantalla completa, resolución de ventana y memoria máxima asignada a Java.
- **Recursos:** límite de descargas simultáneas y opción para forzar IPv4.
- **Almacenamiento:** elegir la carpeta para instalaciones nuevas y desinstalar NightfallCraft con confirmación. La desinstalación elimina también los mundos, configuraciones y mods de esa instancia. Las instalaciones existentes no se mueven al cambiar la carpeta.

Los ajustes se guardan en `%LOCALAPPDATA%\BXCommunityStudio\settings.json`. El límite de memoria se ajusta a la memoria física detectada, reservando aproximadamente 2 GB para Windows y otros procesos. El ajuste de descargas simultáneas también limita los hilos usados para sincronizar archivos.

Discord RPC, DNS sobre HTTPS, idiomas adicionales y fondos/animaciones aún no están disponibles; la pantalla de ajustes lo indica en vez de ofrecer controles sin efecto.

La interfaz principal es una primera adaptación funcional de los bocetos. Las tarjetas no publicadas son espacios reservados y no se pueden instalar. El fondo limpio ya está integrado y optimizado en `assets\backgrounds\nightfallcraft.jpg`. El personaje 3D dinámico todavía no está conectado; los archivos `.blend` recibidos necesitan convertirse en un modelo y material que el renderizador integrado de Rust pueda usar.

La consulta del catálogo y la instalación se ejecutan fuera del hilo de interfaz. La cuenta no se guarda en disco. El inicio de sesión, la carga de skin y el lanzamiento aún requieren validación real con una cuenta autorizada; no se consideran probados hasta que los servicios de Minecraft confirmen esas operaciones.

El launcher guarda un registro de actividad en `%LOCALAPPDATA%\BXCommunityStudio\launcher.log`, con las etapas de inicio, errores y avance de verificación de mods. También supervisa el proceso de Minecraft y guarda su salida en `logs\launcher-stdout.log` y `logs\launcher-stderr.log`, dentro de la instancia. No registra tokens de autenticación.

La instalación y ejecución del juego son para Windows. Linux sigue siendo un objetivo futuro.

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

- `src\main.rs`: coordina la interfaz, autenticación, cambio de skin y lanzamiento.
- `src\auth.rs`: autenticación Microsoft/Xbox/Minecraft y carga oficial de skin.
- `src\catalog.rs`: obtiene y valida la entrada publicada para NightfallCraft.
- `src\diagnostics.rs`: registra localmente la actividad del launcher sin guardar credenciales.
- `src\settings.rs`: carga, valida y guarda preferencias locales del launcher.
- `src\game.rs`: sincronización de mods, preparación de Java/Minecraft/Forge y ejecución.
- `ui\main.slint`: pantalla principal, estados de instancia y diálogo de skin.
- `ui\settings.slint`: navegación y controles de los cuatro apartados de ajustes.
- `assets\backgrounds\nightfallcraft.jpg`: fondo optimizado de NightfallCraft.
- `build.rs`: compila la interfaz Slint durante la compilación de Rust.
- `Cargo.toml` y `Cargo.lock`: dependencias y versiones fijadas.

## Licencias

El código de BX Community Studio no incluye una licencia de reutilización. Slint se usa bajo su licencia Royalty-free para aplicaciones de escritorio propietarias y la interfaz muestra la atribución requerida. Consulta los [términos oficiales de Slint](https://slint.dev/legal/license/). Las dependencias conservan sus propias licencias.

## Alcance conocido

- La sincronización administra únicamente archivos `.jar` directamente dentro de `mods`; no sincroniza `config`, shaders, resource packs ni otros archivos del modpack.
- La cuenta no se guarda en disco: hay que iniciar sesión de nuevo al cerrar el launcher.
- El primer inicio descarga Java, Forge, Minecraft y sus recursos; requiere conexión y espacio libre. El juego usará recursos adicionales mientras esté abierto.
- El acceso depende de que Microsoft/Minecraft acepte el Client ID y de que la cuenta tenga una licencia válida de Java Edition.
- El estado Instalar/Actualizar/Jugar se basa en la versión de catálogo guardada localmente; de todos modos, al iniciar se vuelven a comprobar los hashes de los mods.
- La skin se actualiza en el perfil oficial, pero aún no cambia la figura 3D del fondo ni muestra un render del avatar en la barra lateral.
