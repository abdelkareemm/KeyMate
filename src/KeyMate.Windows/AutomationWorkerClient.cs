using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.Json;

namespace KeyMate.Windows;

public sealed record AutomationWorkerRequest(int X,int Y,string Action,string? Value=null,string? ExpectedTargetId=null);
public sealed record AutomationWorkerResponse(bool Success,string Message,AutomationTarget? Target=null);
/// <summary>Provider calls execute in a disposable, least-privilege process with a bounded lifetime.</summary>
public static class AutomationWorkerClient
{
    public static async Task<AutomationWorkerResponse> RunAsync(AutomationWorkerRequest request,TimeSpan? timeout=null,CancellationToken cancellationToken=default)
    {
        if(request.Value?.Length>1048576)return new(false,"The explicit value is too large.");
        string path=Path.Combine(AppContext.BaseDirectory,"KeyMate.AutomationHost.exe");
        if(!File.Exists(path))return new(false,"The automation worker is missing. Reinstall KeyMate or rebuild the release bundle.");
        using var process=new Process{StartInfo=new ProcessStartInfo(path){UseShellExecute=false,CreateNoWindow=true,RedirectStandardInput=true,RedirectStandardOutput=true,RedirectStandardError=true,StandardInputEncoding=new UTF8Encoding(false),StandardOutputEncoding=Encoding.UTF8,WorkingDirectory=AppContext.BaseDirectory}};
        using var deadline=CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);deadline.CancelAfter(timeout??TimeSpan.FromSeconds(4));
        try {
            if(!process.Start())return new(false,"The automation worker could not start.");
            await process.StandardInput.WriteLineAsync(JsonSerializer.Serialize(request).AsMemory(),deadline.Token).ConfigureAwait(false);
            process.StandardInput.Close();
            string? output=await process.StandardOutput.ReadLineAsync(deadline.Token).ConfigureAwait(false);
            await process.WaitForExitAsync(deadline.Token).ConfigureAwait(false);
            if(output is null||output.Length>65536)return new(false,"The automation worker returned invalid data.");
            var result=JsonSerializer.Deserialize<AutomationWorkerResponse>(output);
            if(result?.Target?.Name.Length>0)result=result with {Target=result.Target with {Name=""}};
            return result??new(false,"The automation worker returned no result.");
        }catch(OperationCanceledException){return new(false,cancellationToken.IsCancellationRequested?"Automation cancelled.":"The application did not respond. Its automation worker was stopped.");}
        catch(Exception e) when(e is System.ComponentModel.Win32Exception or IOException or JsonException or InvalidOperationException){return new(false,"The automation worker failed. The desktop remains available.");}
        finally {try{if(process.Id>0&&!process.HasExited)process.Kill();}catch(InvalidOperationException){}catch(System.ComponentModel.Win32Exception){} }
    }
}
