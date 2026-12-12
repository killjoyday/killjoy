// A disposable foreground window on the Windows runner. The screen time
// service must minimise it, and must leave the process running.
using System;
using System.Windows.Forms;

class SampleGame : Form {
    [System.Runtime.InteropServices.DllImport("user32.dll")]
    static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);

    // Let the form finish creating its window before bringing it forward.
    protected override bool ShowWithoutActivation { get { return true; } }

    [STAThread]
    static void Main(string[] paths) {
        var game = new SampleGame { Text = "Sample game", TopMost = true };
        // The hosted desktop has had no input for the entire build. Move the
        // pointer as well as switching windows so the idle observer sees use.
        var focus = new Timer { Interval = 750 };
        focus.Tick += (sender, args) => {
            focus.Stop();
            mouse_event(1, 1, 0, 0, UIntPtr.Zero);
            game.Activate();
        };
        game.Activated += (sender, args) => System.IO.File.WriteAllText(paths[0] + ".active", "active");
        game.Shown += (sender, args) => focus.Start();
        game.Resize += (sender, args) => {
            if (game.WindowState == FormWindowState.Minimized) {
                focus.Stop();
                System.IO.File.WriteAllText(paths[0], "minimised");
            }
        };
        Application.Run(game);
    }
}
