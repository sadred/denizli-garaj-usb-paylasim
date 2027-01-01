
$ErrorActionPreference='Stop'
$src = @"
using System;
using System.Runtime.InteropServices;
public static class PduV {
  const string D = @"C:\Program Files (x86)\Softing\D-PDU API\1.20.042\VeCom\PDUAPI_SoftingAG_1.20.042.dll";
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUConstruct(IntPtr opt, IntPtr tag);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDestruct();
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetModuleIds(out IntPtr list);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUModuleConnect(uint hMod);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUModuleDisconnect(uint hMod);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetVersion(uint hMod, IntPtr pVer);
  static string Str(IntPtr b, int off) {
    string s = ""; for (int i = 0; i < 64; i++) { byte c = Marshal.ReadByte(b, off + i); if (c == 0) break; s += (char)c; } return s;
  }
  public static string Run() {
    var sb = new System.Text.StringBuilder();
    try {
      uint r = PDUConstruct(IntPtr.Zero, IntPtr.Zero); sb.AppendLine("construct=" + r);
      System.Threading.Thread.Sleep(1200);
      IntPtr list = IntPtr.Zero; r = PDUGetModuleIds(out list);
      int num = Marshal.ReadInt32(list, 4); IntPtr arr = Marshal.ReadIntPtr(list, 8); uint hMod = 0;
      for (int i = 0; i < num; i++) { IntPtr p = new IntPtr(arr.ToInt32() + i * 20); if (Marshal.ReadInt32(p, 0) == 531) hMod = (uint)Marshal.ReadInt32(p, 4); }
      sb.AppendLine("hMod=" + hMod);
      sb.AppendLine("moduleConnect=" + PDUModuleConnect(hMod));
      IntPtr buf = Marshal.AllocHGlobal(320);
      for (int i = 0; i < 320; i++) Marshal.WriteByte(buf, i, 0);
      r = PDUGetVersion(hMod, buf);
      sb.AppendLine("getVersion=" + r);
      if (r == 0) {
        sb.AppendLine("  MVCI Part1=0x" + Marshal.ReadInt32(buf, 0).ToString("X") + " Part2=0x" + Marshal.ReadInt32(buf, 4).ToString("X"));
        sb.AppendLine("  HwSerialNumber=" + Marshal.ReadInt32(buf, 8));
        sb.AppendLine("  HwName='" + Str(buf, 12) + "'");
        sb.AppendLine("  HwVersion=0x" + Marshal.ReadInt32(buf, 76).ToString("X") + " HwDate=0x" + Marshal.ReadInt32(buf, 80).ToString("X") + " HwInterface=0x" + Marshal.ReadInt32(buf, 84).ToString("X"));
        sb.AppendLine("  FwName='" + Str(buf, 88) + "'");
        sb.AppendLine("  FwVersion=0x" + Marshal.ReadInt32(buf, 152).ToString("X") + " FwDate=0x" + Marshal.ReadInt32(buf, 156).ToString("X"));
        sb.AppendLine("  VendorName='" + Str(buf, 160) + "'");
        sb.AppendLine("  PDUApiSwName='" + Str(buf, 224) + "'");
        sb.AppendLine("  PDUApiSwVersion=0x" + Marshal.ReadInt32(buf, 288).ToString("X") + " Date=0x" + Marshal.ReadInt32(buf, 292).ToString("X"));
      }
      sb.AppendLine("moduleDisconnect=" + PDUModuleDisconnect(hMod));
      sb.AppendLine("destruct=" + PDUDestruct());
    } catch (Exception ex) { sb.AppendLine("EX " + ex); }
    return sb.ToString();
  }
}
"@
Add-Type -TypeDefinition $src
[PduV]::Run()
