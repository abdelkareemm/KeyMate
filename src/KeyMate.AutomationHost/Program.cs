using System.IO;
using System.Text;
using System.Text.Json;
using KeyMate.Windows;

internal static class Program
{
    [MTAThread] static int Main()
    {
        Console.InputEncoding=Encoding.UTF8;Console.OutputEncoding=new UTF8Encoding(false);
        AutomationWorkerResponse response;
        try {
            var line=new StringBuilder();int ch;
            while((ch=Console.In.Read())>=0&&ch!='\n'){
                if(line.Length>=1100000)throw new InvalidDataException("Request exceeds the worker limit.");
                line.Append((char)ch);
            }
            var request=JsonSerializer.Deserialize<AutomationWorkerRequest>(line.ToString(),new JsonSerializerOptions{PropertyNameCaseInsensitive=true});
            if(request is null)throw new InvalidDataException("A request is required.");
            bool onScreen=DesktopWindows.Monitors().Any(m=>request.X>=m.Left&&request.Y>=m.Top&&request.X<m.Left+m.Width&&request.Y<m.Top+m.Height);
            if(!onScreen)response=new(false,"Select a point on a connected monitor.");
            else if(request.Action.Equals("Inspect",StringComparison.OrdinalIgnoreCase)){
                var target=AutomationAdapter.InspectAt(request.X,request.Y);
                // No names, text, values, clipboard content, window titles or passwords leave the worker.
                response=target is null?new(false,"No accessible control at that point."):new(true,"Control capabilities inspected.",target with {Name=""});
            }else if(Enum.TryParse<AutomationAction>(request.Action,true,out var action)&&Enum.IsDefined(action)){
                var result=AutomationAdapter.ActAt(request.X,request.Y,action,request.Value,request.ExpectedTargetId);
                response=new(result.Success,result.Message);
            }else response=new(false,"Unknown automation action.");
        }catch(Exception e) when(e is JsonException or InvalidDataException or ArgumentException or InvalidOperationException){response=new(false,"Invalid automation request.");}
        catch(Exception){response=new(false,"The automation provider failed; no action was redirected.");}
        Console.WriteLine(JsonSerializer.Serialize(response));return response.Success?0:2;
    }
}
