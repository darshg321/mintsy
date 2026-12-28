// Flip-flops with every kind of clock edge, enable and reset, carry chains, latches, derived clocks and gated logic.
module top(input clk, input clk2, input rst, input en, input [3:0] d, output [15:0] o);
  // all twenty kinds of flip-flop, as cells: synthesis builds some of them from logic when it can
  wire [19:0] f;
  SB_DFF f0(.Q(f[0]), .C(clk), .D(d[0]));
  SB_DFFSR f1(.Q(f[1]), .C(clk), .R(rst), .D(d[1]));
  SB_DFFSS f2(.Q(f[2]), .C(clk), .S(rst), .D(d[2]));
  SB_DFFR f3(.Q(f[3]), .C(clk), .R(rst), .D(d[3]));
  SB_DFFS f4(.Q(f[4]), .C(clk), .S(rst), .D(d[0]));
  SB_DFFE f5(.Q(f[5]), .C(clk), .E(en), .D(d[1]));
  SB_DFFESR f6(.Q(f[6]), .C(clk), .E(en), .R(rst), .D(d[2]));
  SB_DFFESS f7(.Q(f[7]), .C(clk), .E(en), .S(rst), .D(d[3]));
  SB_DFFER f8(.Q(f[8]), .C(clk), .E(en), .R(rst), .D(d[0]));
  SB_DFFES f9(.Q(f[9]), .C(clk), .E(en), .S(rst), .D(d[1]));
  SB_DFFN f10(.Q(f[10]), .C(clk), .D(d[2]));
  SB_DFFNSR f11(.Q(f[11]), .C(clk), .R(rst), .D(d[3]));
  SB_DFFNSS f12(.Q(f[12]), .C(clk), .S(rst), .D(d[0]));
  SB_DFFNR f13(.Q(f[13]), .C(clk), .R(rst), .D(d[1]));
  SB_DFFNS f14(.Q(f[14]), .C(clk), .S(rst), .D(d[2]));
  SB_DFFNE f15(.Q(f[15]), .C(clk), .E(en), .D(d[3]));
  SB_DFFNESR f16(.Q(f[16]), .C(clk), .E(en), .R(rst), .D(d[0]));
  SB_DFFNESS f17(.Q(f[17]), .C(clk), .E(en), .S(rst), .D(d[1]));
  SB_DFFNER f18(.Q(f[18]), .C(clk), .E(en), .R(rst), .D(d[2]));
  SB_DFFNES f19(.Q(f[19]), .C(clk), .E(en), .S(rst), .D(d[3]));

  // arithmetic: up, down, load, subtract, compare, long carry over several tiles
  reg [31:0] up = 0; reg [12:0] down = 13'h1fff; reg [23:0] acc = 0; reg [8:0] wrap = 0;
  always @(posedge clk) begin
    up <= rst ? {28'd0, d} : up + 1;
    down <= down - (en ? 13'd1 : 13'd3);
    acc <= en ? acc + {d, up[19:0]} : acc - up[23:0];
    wrap <= (wrap == 9'd402) ? 0 : wrap + 1;
  end
  wire less = acc < up[23:0], equal = acc[7:0] == up[7:0], signed_less = $signed(acc[15:0]) < $signed(down);

  // two clocks, and one made from logic
  reg [7:0] b = 0; reg [3:0] ripple = 0;
  always @(posedge clk2) b <= {b[6:0], up[3] ^ b[7]};
  always @(posedge clk) ripple[0] <= ~ripple[0];
  always @(posedge ripple[0]) ripple[1] <= ~ripple[1];
  always @(negedge ripple[1]) ripple[2] <= ~ripple[2];
  always @(posedge ripple[2]) ripple[3] <= ~ripple[3];

  // latches, transparent high and low; undefined in Verilog until they were open once
  reg l0, l1;
  always @* if (en) l0 = d[0];
  always @* if (!d[3]) l1 = d[1] ^ d[2];

  // a wide function in many tables, and a shift register
  reg [40:0] shift = 0;
  always @(posedge clk) shift <= {shift[39:0], ^{shift[40], shift[37], d}};
  wire [3:0] wide = shift[3:0] ^ shift[7:4] & shift[11:8] | ~shift[15:12] ^ {4{&shift[20:16]}} ^ {4{|shift[30:21]}};

  assign o[9:0] = f[9:0] ^ {f[14:10], f[19:15]};
  assign o[10] = ^up ^ ^down;
  assign o[11] = ^acc ^ ^wrap;
  assign o[12] = less ^ equal ^ signed_less;
  assign o[13] = ^b ^ ripple[3] ^ ripple[1];
  assign o[14] = l0 ^ l1;
  assign o[15] = ^wide;
endmodule
