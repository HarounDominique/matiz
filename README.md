# Matiz

*Gestor de ventanas por espacios de color para Windows 11.*

Agrupa las ventanas de Windows 11 en espacios de trabajo con nombre y color (hasta 9). Empiezas con uno y abres más
según los necesitas. Cambias de espacio en un segundo y ves
siempre dónde estás: el borde de cada ventana lleva el color de su espacio, igual que el icono de la bandeja y una píldora
flotante con el nombre del espacio actual.

## El panel

Clic en la píldora (o en el icono de la bandeja, o `Alt+Shift+Espacio`) despliega el panel:

- **Pestañas de color**, una por espacio abierto, con su número. Clic para ver ese espacio; doble clic para
  renombrarlo. **«+ Nuevo espacio»** abre otro y te pide el nombre; la `✕` de la pestaña lo cierra (sus ventanas siguen
  abiertas, solo salen del espacio).
- **Mosaico** con las ventanas del espacio: icono, aplicación y título. Clic en una tesela trae esa ventana al frente
  y el panel sigue abierto encima, para ir explorando; arrástrala a otra pestaña para moverla; el `✎` le pone un título
  propio (vacío vuelve al original; la ventana real no cambia); la `✕` la saca del espacio.
- **Añadir ventanas**: lista de todo lo abierto (aplicaciones, navegadores, terminales…). Escribe para filtrar,
  marca las que quieras y pulsa «Añadir».
- **Pantalla completa**: doble clic en una zona vacía del panel, el botón ⤢ o F11. Ocupa la pantalla y enseña cada
  ventana del espacio en una tarjeta grande con su previsualización: en vivo si está visible, y la última foto si
  está minimizada (se toma al dejar de usarla o al minimizarla el gestor). Clic en una tarjeta lleva a esa ventana;
  doble clic en vacío, F11 o Esc vuelven a la vista compacta.
- **Ventanas que se abren fuera de la pantalla** (por ejemplo, una terminal que recuerda una posición de otro monitor):
  el gestor las centra en el monitor donde está el ratón. Si se abren minimizadas o maximizadas, siguen así y, al
  restaurarlas, salen centradas. Las que se abren bien no se tocan.
- **Soltar ventanas**: con el panel abierto, coge cualquier ventana por su barra de título y suéltala encima del panel
  (o sobre una pestaña) para meterla en ese espacio. Si lo que arrastras es una pestaña del navegador (Chrome, Edge,
  Brave, Firefox), al soltarla vuelve a su ventana y entra en el espacio esa pestaña.
- **Pestañas de navegador**: un navegador siempre entra por pestaña (por atajo o arrastre, la seleccionada), así que
  cambiar de pestaña no cambia lo que hay en el espacio. En «Añadir ventanas», cada navegador es un encabezado con
  sus pestañas debajo para marcar solo las que hagan falta. Cada pestaña tiene su tesela: clic la abre y la selecciona. Si la cierras en el navegador, la tesela se
  queda en gris y tachada («Cerrada»); clic la reabre con su dirección (se guarda cuando la pestaña está seleccionada).
  Cada pestaña lleva el icono que le pone el navegador (el del documento, la hoja de cálculo, la web…): se recorta
  de su barra de pestañas cuando la ventana está a la vista, sin conectarse a internet, y se guarda.
  Las pestañas se leen con la accesibilidad de Windows (UI Automation): solo la barra de pestañas y la de direcciones,
  nunca el contenido de las páginas. Se reconocen por título y posición, así que si a la vez cambias el título y la
  mueves de sitio, puede darse por cerrada.
- Los cuadros de texto (nombre del espacio, título propio, filtro) son nativos: doble clic selecciona una palabra,
  Ctrl+A todo, Ctrl+Retroceso borra la palabra anterior.
- «Ir a este espacio» restaura sus ventanas y minimiza las de los demás. Clic en el nombre para renombrarlo.

El panel se cierra al pinchar fuera de él (salvo si ese clic es para arrastrar una ventana hasta el panel), con `Esc`
o con la `✕`. La píldora se arrastra adonde quieras y recuerda la posición; clic derecho abre el menú.

## Atajos

| Atajo | Acción |
|---|---|
| `Alt+Shift+1..9` | Cambiar al espacio N (si no está abierto, lo abre) |
| `Alt+Shift+Espacio` | Abrir o cerrar el panel |
| `Win+Alt+Shift+1..9` | Mover la ventana activa al espacio N |
| `Win+Alt+Shift+0` | Sacar la ventana activa de su espacio |

En el panel: `1-9` cambia de espacio, `Mayús+1-9` mueve allí la última ventana que usaste, `←`/`→` recorre las
pestañas, `Intro` va al espacio que estás viendo, `F2` renombra y `Esc` cierra.

Si pasas con Alt+Tab o con el ratón a una ventana de otro espacio, ese espacio pasa a ser el actual.

## Configuración

`%APPDATA%\matiz\config.json` (menú › Editar configuración, y después Recargar):

- `espacios`: nombre, color (`#RRGGBB`) y si está abierto (`activo`) cada uno.
- `atajo_cambiar` / `atajo_mover`: modificadores (`Ctrl`, `Alt`, `Shift`, `Win`). No uses `Ctrl+Alt`: es AltGr en el
  teclado español.
- `minimizar_sin_asignar`: al cambiar, minimizar también las ventanas sin espacio.
- `colorear_barra_titulo`: pintar la barra de título (solo apps con barra estándar).
- `indicador`: posición inicial de la píldora, antes de arrastrarla: `abajo-derecha` (por defecto), `abajo-centro`,
  `abajo-izquierda`, `arriba-…` u `oculto`.

Las asignaciones se guardan en `estado.json` y se recuperan si reinicias la app, pero no tras reiniciar Windows. Los
errores van a `registro.log`.

## Compilar

```
cargo build --release   # target\release\matiz.exe, ~270 KB, sin dependencias
cargo test
```

Rust + `windows-sys` (Win32 directo), un solo hilo con bucle de mensajes.

**Vista general**: un clic en la píldora oscurece la pantalla y enseña una tarjeta flotante por cada espacio abierto,
con un borde fino de su color y sus ventanas en miniatura (en vivo las visibles, la última foto o el icono las demás).
Clic en una tarjeta: se va a ese espacio; en una miniatura: a esa ventana o pestaña. Arrastrar una miniatura a otra
tarjeta la cambia de espacio. «Gestionar» abre el panel de ese espacio. Llevar una ventana cogida por su barra de título
hasta la píldora también abre la vista general: soltándola sobre una tarjeta entra en ese espacio, o en uno nuevo sobre
«Nuevo espacio». «+ Nuevo espacio» abre uno y
lleva al panel para ponerle nombre; soltar ahí una miniatura lo crea con esa ventana dentro. Se cierra con Esc, un clic en el fondo o al
cambiar de ventana; los números 1-9 van directos a ese espacio.

`abrir_al_pasar_ms` (config.json): milisegundos con el cursor sobre la píldora para abrir el panel (500; 0 = solo con clic).
Abierto así es una vista previa: no quita el foco y se oculta al quitar el cursor de la píldora y del panel; un clic o
una tecla en el panel lo deja fijo hasta pinchar fuera.

## Una ventana en varios espacios

Una misma ventana o pestaña puede estar en varios espacios: meterla en otro (arrastrándola, desde «Añadir» o en la vista
general) la añade sin sacarla de donde estaba, y sigue a la vista al cambiar entre ellos. Arrastrar su tesela de un
espacio a otro la mueve solo desde ese espacio; la cruz de la tesela la quita solo del espacio que se está viendo. El
atajo y el menú «Mover a» sí la sacan de todos.

## Mosaico al cambiar de espacio

Al cambiar a un espacio, todas sus ventanas se abren repartidas por los monitores, empezando por el principal (que se
lleva las que sobren y la última que se usó): una sola, maximizada; dos, a mitades; tres, una a la izquierda y dos
apiladas; cuatro, 2×2. Con dos monitores y cuatro ventanas, dos por monitor al 50 %. Se desactiva con
`"organizar_al_cambiar": false` en `config.json`.

Las pestañas de un espacio que están en la misma ventana del navegador se separan al abrirlo, cada una en su propia
ventana (del mismo perfil), para verlas todas a la vez; al salir del espacio, o al cerrar el gestor, vuelven como
pestañas a su ventana de origen, en su orden. El navegador no deja mover pestañas desde fuera: se abre su dirección y
se cierra la original, así que lo no guardado de la página (formularios, posición de lectura, «atrás») no viaja. Si en
una ventana separada se abren más pestañas, esa ventana se queda como está. Se desactiva con
`"separar_pestanas": false`.

## Desarrollo

`GV_PERFIL=<nombre>` arranca una instancia aparte (datos en `%APPDATA%\matiz-<nombre>`, sin icono en la bandeja,
sin atajos y sin recolocar ventanas nuevas) para probar la interfaz sin tocar los espacios de verdad.

## Licencia

[MIT](LICENSE)
