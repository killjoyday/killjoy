// A disposable foreground window on the Windows runner. The screen time
// service must minimise it, and must leave the process running.
using System;
using System.Windows.Forms;

class SampleGame : Form {
    [STAThread]
    static void Main(string[] paths) {
        var game = new SampleGame { Text = "Sample game", TopMost = true };
        game.Shown += (sender, args) => game.Activate();
        var focus = new Timer { Interval = 300 };
        focus.Tick += (sender, args) => game.Activate();
        focus.Start();
        game.Resize += (sender, args) => {
            if (game.WindowState == FormWindowState.Minimized) {
                focus.Stop();
                System.IO.File.WriteAllText(paths[0], "minimised");
            }
        };
        Application.Run(game);
    }
}
