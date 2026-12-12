// A disposable foreground window on the Windows runner. The screen time
// service must minimise it, and must leave the process running.
using System;
using System.Windows.Forms;

class SampleGame : Form {
    [STAThread]
    static void Main() {
        var game = new SampleGame { Text = "Sample game", TopMost = true };
        game.Shown += (sender, args) => game.Activate();
        game.Resize += (sender, args) => {
            if (game.WindowState == FormWindowState.Minimized)
                Console.WriteLine("minimised");
        };
        Application.Run(game);
    }
}
