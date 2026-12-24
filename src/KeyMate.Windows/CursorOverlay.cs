using System.Globalization;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Threading;
using Pen=System.Windows.Media.Pen;
using Brushes=System.Windows.Media.Brushes;
using ColorConverter=System.Windows.Media.ColorConverter;
using Brush=System.Windows.Media.Brush;
using Color=System.Windows.Media.Color;
using Point=System.Windows.Point;

namespace KeyMate.Windows;

/// <summary>Small native transparent windows composited independently; never capture input or activate.</summary>
public sealed class CursorOverlay : IDisposable
{
    private readonly Dictionary<string,PointerWindow> pointers=new();
    private AnnotationWindow? annotations;
    private bool disposed;
    public void SetCursor(string userId,double x,double y,string color,string label,double size=28,bool visible=true,string shape="Pointer",bool click=false,bool trail=false)
    {
        ObjectDisposedException.ThrowIf(disposed,this);
        if(!double.IsFinite(x)||!double.IsFinite(y)||!double.IsFinite(size))return;
        if(!pointers.TryGetValue(userId,out var window)){window=new PointerWindow();pointers.Add(userId,window);}
        if(!visible){window.Hide();return;}
        window.Update(x,y,ParseColor(color),label,Math.Clamp(size,12,96),shape,click,trail);
    }
    public void RemoveCursor(string userId){if(pointers.Remove(userId,out var pointer))pointer.Close();}
    public void HideAll(){foreach(var window in pointers.Values)window.Hide();annotations?.Hide();}
    public void AddAnnotation(double x1,double y1,double x2,double y2,string color,double thickness=3)
    {
        if(!double.IsFinite(x1)||!double.IsFinite(y1)||!double.IsFinite(x2)||!double.IsFinite(y2))return;
        annotations??=new AnnotationWindow();annotations.Add(new Point(x1,y1),new Point(x2,y2),ParseColor(color),Math.Clamp(thickness,1,32));
    }
    public void ClearAnnotations(){annotations?.Clear();}
    public void Dispose(){if(disposed)return;foreach(var p in pointers.Values)p.Close();pointers.Clear();annotations?.Close();disposed=true;}
    private static Color ParseColor(string color){try{return (Color)ColorConverter.ConvertFromString(color);}catch(Exception e) when(e is FormatException or ArgumentException or NotSupportedException){return Colors.DodgerBlue;}}

    private abstract class TransparentWindow:Window
    {
        protected nint Hwnd;
        protected TransparentWindow()
        {
            WindowStyle=WindowStyle.None;AllowsTransparency=true;Background=Brushes.Transparent;ShowInTaskbar=false;ShowActivated=false;Topmost=true;ResizeMode=ResizeMode.NoResize;Focusable=false;IsHitTestVisible=false;
            SourceInitialized+=(_,_)=>{
                Hwnd=new WindowInteropHelper(this).Handle;
                long style=Native.GetWindowLongPtr(Hwnd,-20).ToInt64();
                Native.SetWindowLongPtr(Hwnd,-20,new nint(style|0x20|0x80|0x08000000)); // TRANSPARENT, TOOLWINDOW, NOACTIVATE
                HwndSource.FromHwnd(Hwnd)?.AddHook((nint h,int msg,nint wp,nint lp,ref bool handled)=>{if(msg==0x84){handled=true;return new nint(-1);}if(msg==0x21){handled=true;return new nint(3);}return 0;});
            };
        }
        protected void Place(int x,int y,int width,int height){if(Hwnd!=0)Native.SetWindowPos(Hwnd,new nint(-1),x,y,width,height,0x10|0x40);}
    }
    private sealed class PointerWindow:TransparentWindow
    {
        private readonly PointerDrawing drawing=new();
        private readonly DispatcherTimer timer;
        private bool dirty;
        private double x,y;
        private DateTime clickUntil;
        public PointerWindow()
        {
            Width=250;Height=160;Content=drawing;
            timer=new DispatcherTimer(DispatcherPriority.Render){Interval=TimeSpan.FromMilliseconds(16)};
            timer.Tick+=(_,_)=>RenderLatest();
            Closed+=(_,_)=>timer.Stop();
        }
        public void Update(double px,double py,Color color,string label,double size,string shape,bool click,bool trail)
        {
            x=px;y=py;drawing.Color=color;drawing.Label=label.Length>32?label[..31]+"…":label;drawing.Size=size;drawing.Shape=shape;drawing.Trail=trail;
            drawing.UpdateHistory(px,py,trail);
            if(click)clickUntil=DateTime.UtcNow.AddMilliseconds(320);
            drawing.Click=DateTime.UtcNow<clickUntil;
            dirty=true;
            if(!IsVisible){Show();RenderLatest();}
            if(!timer.IsEnabled)timer.Start();
        }
        private void RenderLatest()
        {
            if(!IsVisible){timer.Stop();return;}
            bool click=DateTime.UtcNow<clickUntil;
            if(!dirty&&click==drawing.Click){if(!click)timer.Stop();return;}
            drawing.Click=click;dirty=false;
            double scale=Hwnd==0?1:Native.GetDpiForWindow(Hwnd)/96d;if(scale<=0)scale=1;
            drawing.Scale=scale;
            drawing.Origin=new Point(x,y);
            Place((int)Math.Round(x-24*scale),(int)Math.Round(y-24*scale),(int)Math.Ceiling(250*scale),(int)Math.Ceiling(160*scale));
            drawing.InvalidateVisual();
        }
    }
    private sealed class PointerDrawing:FrameworkElement
    {
        public Color Color;public string Label="",Shape="Pointer";public double Size=28,Scale=1;public bool Click,Trail;
        public Point Origin;
        private readonly Queue<Point> history=new();
        public void UpdateHistory(double x,double y,bool enabled){if(!enabled){history.Clear();return;}if(history.Count>=12)history.Dequeue();history.Enqueue(new Point(x,y));}
        protected override void OnRender(DrawingContext dc)
        {
            base.OnRender(dc);
            var fill=new SolidColorBrush(Color);fill.Freeze();var outline=new Pen(Brushes.White,1.8);outline.Freeze();
            double x=24,y=24,s=Size;
            if(Click)dc.DrawEllipse(null,new Pen(fill,3),new Point(x,y),s*.7,s*.7);
            if(Trail){int i=0;foreach(var p in history){i++;dc.DrawEllipse(new SolidColorBrush(System.Windows.Media.Color.FromArgb((byte)(20+i*7),Color.R,Color.G,Color.B)),null,new Point(x+(p.X-Origin.X)/Scale,y+(p.Y-Origin.Y)/Scale),3,3);}}
            switch(Shape.ToLowerInvariant()){
                case "text":dc.DrawLine(new Pen(fill,3),new Point(x,y),new Point(x,y+s));dc.DrawLine(outline,new Point(x-4,y),new Point(x+4,y));dc.DrawLine(outline,new Point(x-4,y+s),new Point(x+4,y+s));break;
                case "crosshair":case "drawing":dc.DrawLine(new Pen(fill,2),new Point(x-s/2,y),new Point(x+s/2,y));dc.DrawLine(new Pen(fill,2),new Point(x,y-s/2),new Point(x,y+s/2));break;
                case "busy":dc.DrawEllipse(null,new Pen(fill,4),new Point(x,y),s*.35,s*.35);break;
                case "forbidden":dc.DrawEllipse(null,new Pen(fill,3),new Point(x,y),s*.35,s*.35);dc.DrawLine(new Pen(fill,3),new Point(x-s*.25,y+s*.25),new Point(x+s*.25,y-s*.25));break;
                case "resize":dc.DrawLine(new Pen(fill,4),new Point(x-s/2,y),new Point(x+s/2,y));dc.DrawLine(outline,new Point(x-s/2,y),new Point(x-s*.25,y-s*.2));dc.DrawLine(outline,new Point(x+s/2,y),new Point(x+s*.25,y+s*.2));break;
                case "dragging":dc.DrawEllipse(fill,outline,new Point(x,y),s*.3,s*.3);break;
                default:
                    var geometry=new StreamGeometry();using(var context=geometry.Open()){context.BeginFigure(new Point(x,y),true,true);context.LineTo(new Point(x+s*.19,y+s),true,false);context.LineTo(new Point(x+s*.4,y+s*.66),true,false);context.LineTo(new Point(x+s*.75,y+s*.58),true,false);}geometry.Freeze();dc.DrawGeometry(fill,outline,geometry);break;
            }
            if(Label.Length>0){
                var text=new FormattedText(Label,CultureInfo.CurrentUICulture,System.Windows.FlowDirection.LeftToRight,new Typeface("Segoe UI"),12,Brushes.White,VisualTreeHelper.GetDpi(this).PixelsPerDip){MaxTextWidth=180,Trimming=TextTrimming.CharacterEllipsis};
                var box=new Rect(x+15,y+s+5,Math.Min(186,text.Width+12),23);dc.DrawRoundedRectangle(new SolidColorBrush(System.Windows.Media.Color.FromArgb(235,25,36,55)),null,box,5,5);dc.DrawText(text,new Point(box.Left+6,box.Top+3));
            }
        }
    }
    private sealed class AnnotationWindow:TransparentWindow
    {
        private readonly AnnotationDrawing drawing=new();
        private readonly DispatcherTimer expiry;
        public AnnotationWindow(){Content=drawing;var bounds=DesktopWindows.GetVirtualBounds();Left=bounds.X;Top=bounds.Y;Width=bounds.Width;Height=bounds.Height;expiry=new DispatcherTimer{Interval=TimeSpan.FromSeconds(1)};expiry.Tick+=(_,_)=>{drawing.Expire();if(drawing.Count==0){Hide();expiry.Stop();}};Closed+=(_,_)=>expiry.Stop();}
        public void Add(Point a,Point b,Color color,double width)
        {
            if(!IsVisible)Show();var bounds=DesktopWindows.GetVirtualBounds();Place(bounds.X,bounds.Y,bounds.Width,bounds.Height);
            double scale=Hwnd==0?1:Native.GetDpiForWindow(Hwnd)/96d;if(scale<=0)scale=1;
            drawing.Add(new Point((a.X-bounds.X)/scale,(a.Y-bounds.Y)/scale),new Point((b.X-bounds.X)/scale,(b.Y-bounds.Y)/scale),color,width);expiry.Start();
        }
        public void Clear(){drawing.Clear();Hide();expiry.Stop();}
    }
    private sealed class AnnotationDrawing:FrameworkElement
    {
        private readonly Queue<(Point A,Point B,Color Color,double Width,DateTime Time)> segments=new();
        public int Count=>segments.Count;
        public void Add(Point a,Point b,Color color,double width){if(segments.Count>=4096)segments.Dequeue();segments.Enqueue((a,b,color,width,DateTime.UtcNow));InvalidateVisual();}
        public void Clear(){segments.Clear();InvalidateVisual();}
        public void Expire(){while(segments.TryPeek(out var s)&&DateTime.UtcNow-s.Time>TimeSpan.FromSeconds(30))segments.Dequeue();InvalidateVisual();}
        protected override void OnRender(DrawingContext dc){foreach(var s in segments)dc.DrawLine(new Pen(new SolidColorBrush(s.Color),s.Width){StartLineCap=PenLineCap.Round,EndLineCap=PenLineCap.Round},s.A,s.B);}
    }
}

